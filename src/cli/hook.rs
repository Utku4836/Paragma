//! Paragma's opt-in native hooks. Only a project-open event may return a
//! brief to its originating client. All other accepted events are local
//! observations: they cannot emit chat, consume a recommendation as seen,
//! start a new turn, or create a handoff. No raw payload reaches logs.
use super::Context;
use crate::output::now;
use crate::project::{Home, Project};
use crate::state::{State, conversation, journal::Did, links::Links};
use crate::testrun::{Run, parse};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    /// The agent calling: claude or codex
    agent: String,
}

/// The agents whose hooks pg answers.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub fn named(name: &str) -> Option<Agent> {
        match name {
            "claude" => Some(Agent::Claude),
            "codex" => Some(Agent::Codex),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
    }
}

/// An oversized notification is ignored, not partly accepted.
const MAX_FRAME: usize = 256 * 1024;
const LOG_SIZE: u64 = 200_000;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Event {
    Open,
    Tool,
    ToolFailed,
    Stop,
    Passive,
}

impl Event {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "SessionStart" => Self::Open,
            "PostToolUse" => Self::Tool,
            "PostToolUseFailure" => Self::ToolFailed,
            "Stop" => Self::Stop,
            // Older installations may still send these. Do not inspect their contents.
            "PreToolUse" | "UserPromptSubmit" | "PreCompact" => Self::Passive,
            _ => return None,
        })
    }
}

pub fn run(a: Args) -> Result<()> {
    let Some(agent) = Agent::named(&a.agent) else { bail!("pg hook claude|codex, not {:?}", a.agent) };
    let mut input = Vec::new();
    let read = std::io::stdin().take((MAX_FRAME + 1) as u64).read_to_end(&mut input);
    let text = std::str::from_utf8(&input);
    let outcome = if read.is_ok()
        && input.len() <= MAX_FRAME
        && let Ok(input) = text
    {
        match answer(agent, input) {
            Ok(Some(out)) => {
                print!("{out}");
                "open context"
            }
            Ok(None) => "quiet",
            Err(_) => "ignored",
        }
    } else {
        "ignored"
    };
    if std::env::var_os("PARAGMA_HOOK_DEBUG").is_some() {
        log(&format!("{} {outcome}", agent.id()));
    }
    Ok(())
}

fn id(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
}

/// Store only the digest of a native delivery identifier. Without a
/// trustworthy identifier, equal payloads are not evidence of a replay.
fn receipt(agent: Agent, name: &str, event: &Value) -> Option<String> {
    let session = id(&event["session_id"])?;
    let delivery = id(&event["event_id"]).or_else(|| {
        matches!(name, "PostToolUse" | "PostToolUseFailure").then(|| id(&event["tool_use_id"])).flatten()
    })?;
    let identity = json!([agent.id(), name, session, id(&event["turn_id"]), delivery]);
    Some(crate::project::files::digest(identity.to_string().as_bytes()))
}

/// This table is device-local derived state. The newest 1024 IDs per
/// project cover retries without accumulating event bodies or growing forever.
fn claim(tx: &rusqlite::Transaction<'_>, key: &str) -> Result<bool> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS hook_receipts(key TEXT UNIQUE NOT NULL)")?;
    let claimed = tx.execute("INSERT OR IGNORE INTO hook_receipts(key) VALUES (?1)", [key])? != 0;
    if claimed {
        tx.execute("DELETE FROM hook_receipts WHERE rowid <= (SELECT rowid FROM hook_receipts ORDER BY rowid DESC LIMIT 1 OFFSET 1024)", [])?;
    }
    Ok(claimed)
}

/// Offered only on explicit request. Opening the database read-only is
/// intentional: inspecting hooks must not register a session, migrate
/// memory, claim a replay, or mark an unseen suggestion as delivered.
pub(super) fn diagnostics(project: &Project) -> Result<()> {
    use rusqlite::{Connection, OpenFlags, OptionalExtension};
    let path = project.state_path();
    if !path.try_exists()? {
        println!("No local hook observations yet.");
        return Ok(());
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut seen = false;
    for (agent, label) in [("claude", "Claude Code"), ("codex", "Codex")] {
        let value: Option<String> = db
            .query_row("SELECT value FROM meta WHERE key = ?1", [format!("hooks:{agent}")], |r| r.get(0))
            .optional()?;
        let Some(value) = value else { continue };
        let mut p = value.split_whitespace();
        let (Some(at), Some(ms), Some(name)) = (
            p.next().and_then(|s| s.parse::<i64>().ok()),
            p.next().and_then(|s| s.parse::<u64>().ok()),
            p.next().filter(|s| Event::parse(s).is_some()),
        ) else {
            continue;
        };
        println!("{label}: last local {name}, {} ({ms} ms).", crate::output::ago(at, now()));
        seen = true;
    }
    if !seen {
        println!("No local hook observations yet.");
    }
    let tracked: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'hook_receipts')",
        [],
        |row| row.get(0),
    )?;
    let receipts: i64 = if tracked {
        db.query_row("SELECT COUNT(*) FROM (SELECT 1 FROM hook_receipts LIMIT 1024)", [], |row| row.get(0))?
    } else {
        0
    };
    println!("Replay protection: {receipts}/1024 recent delivery identifiers retained; no event bodies.");
    Ok(())
}

fn answer(agent: Agent, input: &str) -> Result<Option<String>> {
    if input.len() > MAX_FRAME {
        return Ok(None);
    }
    let event: Value = serde_json::from_str(input)?;
    let Some(name) = event["hook_event_name"].as_str() else { return Ok(None) };
    let Some(kind) = Event::parse(name).filter(|k| *k != Event::Passive) else { return Ok(None) };
    // Clients also label compaction and clearing as SessionStart. Neither
    // operation opens a project, so neither may push context into a turn.
    if kind == Event::Open
        && !(event["source"].is_null() || matches!(event["source"].as_str(), Some("startup" | "resume")))
    {
        return Ok(None);
    }
    let Some(cwd) = event["cwd"]
        .as_str()
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .and_then(|p| p.canonicalize().ok())
        .filter(|p| p.is_dir())
    else {
        return Ok(None);
    };
    if matches!(kind, Event::Tool | Event::ToolFailed)
        && (id(&event["tool_name"]).is_none() || !event["tool_input"].is_object())
    {
        return Ok(None);
    }
    // Do not let an ambient PARAGMA_PROJECT turn an unrelated worktree's
    // event into a read of another project's brief or a write of its history.
    let home = Home::locate();
    if crate::project::personal::ProjectBoundary::new(&home.root).excludes(&cwd) {
        return Ok(None);
    }
    let Some(project) = unique_project(&home, &cwd) else { return Ok(None) };
    let Some(session) = id(&event["session_id"]) else { return Ok(None) };
    if std::env::set_current_dir(&cwd).is_err() {
        return Ok(None);
    }
    // SAFETY: pg hook is a standalone process; no worker has been started.
    unsafe { std::env::set_var("PARAGMA_SESSION", conversation::of_agent(agent.id(), session)) };
    let cx = Context { home, project: Some(project.clone()), budget: 1200, cwd };
    let started = std::time::Instant::now();
    let state = if kind == Event::Open { State::open(&project)? } else { State::open_for_hook(&project)? };
    let tx = rusqlite::Transaction::new_unchecked(state.conn(), rusqlite::TransactionBehavior::Immediate)?;
    if let Some(key) = receipt(agent, name, &event)
        && !claim(&tx, &key)?
    {
        return Ok(None);
    }
    // The ONLY producer of a host response is the typed Open branch.
    let response = match kind {
        Event::Open => {
            tx.commit()?; // The normal project brief opens its own state connection.
            let brief = session_start(&cx, &project)?;
            Some(json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":brief}}).to_string())
        }
        Event::Tool | Event::ToolFailed => {
            observe_tool(&cx, &project, &state, &event, kind)?;
            tx.commit()?; // A failed or interrupted observation may be retried.
            None
        }
        Event::Stop | Event::Passive => {
            tx.commit()?;
            None
        }
    };
    hook_seen(&state, agent.id(), name, started.elapsed().as_millis() as u64);
    if matches!(kind, Event::Open | Event::Stop) {
        crate::sync::trigger(&cx.home);
    }
    Ok(response)
}

/// Native hosts may use a different spelling for the same worktree (e.g.
/// macOS /var and /private/var). Resolve both sides, including links saved
/// under a second alias. A repeated spelling of the same project is fine;
/// two different projects sharing that real directory are not.
fn unique_project(home: &Home, cwd: &Path) -> Option<Project> {
    use crate::state::links::folder_key;
    const ROOT_LIMIT: usize = 256;
    let ancestors: std::collections::HashSet<_> = cwd.ancestors().map(folder_key).collect();
    let links = Links::load(home);
    let roots = links.linked_roots();
    // A lookup that did not inspect every link cannot prove uniqueness.
    // Leave explicit pg open available rather than interrupting the host.
    if roots.len() > ROOT_LIMIT {
        return None;
    }
    let mut current: Option<Project> = None;
    for (root, projects) in roots {
        let path = Path::new(root);
        if !path.is_absolute() || !path.canonicalize().is_ok_and(|p| ancestors.contains(&folder_key(&p))) {
            continue;
        }
        for (name, _) in projects {
            if crate::project::check_name(name).is_err() || current.as_ref().is_some_and(|p| p.name == *name) {
                continue;
            }
            if let Some(project) = home.project(name) {
                if current.is_some() {
                    return None;
                }
                current = Some(project);
            }
        }
    }
    let memory = home
        .root
        .canonicalize()
        .ok()
        .and_then(|root| super::memory_folder_project(&Home { root }, cwd).and_then(|p| home.project(&p)));
    match (current, memory) {
        (Some(linked), Some(in_memory)) if linked.name != in_memory.name => None,
        (linked, in_memory) => linked.or(in_memory),
    }
}

fn session_start(cx: &Context, project: &crate::project::Project) -> Result<String> {
    let brief = super::open::brief_at_start(cx, project, false)?;
    Ok(format!(
        "Paragma: this folder belongs to project {}. Its brief, as `pg open` gives it (no need to run it again):\n{brief}",
        project.name
    ))
}

/// Return a worktree-relative label without reading the selected file.
fn local_label(cx: &Context, project: &Project, path: &str) -> Option<String> {
    use std::path::Component;
    let p = Path::new(path);
    if path.is_empty()
        || path.len() > 2048
        || path.chars().any(char::is_control)
        || p.components().any(|c| c == Component::ParentDir)
    {
        return None;
    }
    let file = cx.cwd.join(p);
    let private = crate::project::personal::ProjectBoundary::new(&cx.home.root);
    if private.excludes_checkout(&file) {
        return None;
    }
    // A deleted file may no longer resolve. Check containment through
    // the nearest existing parent for deleted entries.
    let existing = file.ancestors().find(|a| a.exists())?;
    let actual = existing.canonicalize().ok()?;
    let physical = actual.join(file.strip_prefix(existing).ok()?);
    for linked in cx.code_dirs(project) {
        let Ok(root) = linked.canonicalize() else { continue };
        // Windows project links are case-folded on disk. Compare components
        // of the canonical paths (not a raw string prefix); preserve
        // the actual on-disk spelling in the evidence.
        let mut parts = physical.components();
        let matches = root.components().all(|expected| {
            parts.next().is_some_and(|next| {
                expected == next
                    || (cfg!(windows)
                        && expected.as_os_str().to_string_lossy().to_uppercase()
                            == next.as_os_str().to_string_lossy().to_uppercase())
            })
        });
        if matches {
            let label = parts.as_path().to_string_lossy().replace('\\', "/");
            if !label.is_empty() {
                return Some(label);
            }
        }
    }
    None
}

/// A document worth keeping with the notes: a workbook, a document, a
/// deck, a PDF, a table of data (by its form, the extension).
pub fn is_document(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "xlsx" | "xlsm" | "xls" | "docx" | "doc" | "pptx" | "ppt" | "pdf" | "csv" | "tsv" | "odt" | "ods" | "odp"
    )
}

/// Local observations only. A statusless diagnostic never becomes a skill
/// suggestion or a passing/failing run on the strength of its text alone.
fn observe_tool(cx: &Context, project: &Project, state: &State, event: &Value, kind: Event) -> Result<()> {
    let tool = event["tool_name"].as_str().unwrap_or("");
    if matches!(tool, "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "apply_patch") {
        if kind == Event::ToolFailed || event["tool_response"]["is_error"] == true || !event["error"].is_null() {
            return Ok(());
        }
        let mut labels = std::collections::BTreeSet::new();
        for file in edited_files(tool, &event["tool_input"]).into_iter().take(64) {
            if let Some(label) = local_label(cx, project, &file) {
                labels.insert(label);
            }
        }
        if !labels.is_empty() {
            for file in labels {
                state.record(Did::Edit { file })?;
            }
        }
        return Ok(());
    }
    if tool == "Read"
        && kind == Event::Tool
        && let Some(f) = event["tool_input"]["file_path"].as_str().filter(|p| is_document(p))
        && let Some(file) = local_label(cx, project, f)
    {
        state.record(Did::ReadFile { file })?;
    }
    if tool != "Bash" {
        return Ok(());
    }
    let command = event["tool_input"]["command"].as_str().unwrap_or("").trim();
    if command.is_empty() || command.len() > 4096 || calls_pg(command) {
        return Ok(());
    }
    let (output, exit) = tool_output(event);
    // A quoted test summary is not a native process exit. Leave text-only
    // output available to the human/explicit pg run, not the run ledger.
    let Some(exit) = exit else { return Ok(()) };
    let parsed = parse::parse(&output);
    let failed = !parsed.failed.is_empty() || parse::suite_failed(&output, &parsed);
    let tests = failed || parsed.passed > 0 || parse::suite_passed(&output, &parsed);
    if !tests && (exit == 0 || parsed.errors.is_empty()) {
        return Ok(());
    }
    let secrets = crate::project::env::load(project);
    let clean = |s: &str| crate::record::secrets::mask(&crate::project::env::hide(s, &secrets)).0;
    let run = Run {
        at: now(),
        command: clean(&crate::testrun::normalized(command)),
        exit,
        seconds: event["duration_ms"].as_f64().unwrap_or(0.0).max(0.0) / 1000.0,
        failing: parsed.failed.iter().take(128).map(|s| clean(&crate::output::one_line(s, 512))).collect(),
        passed: parsed.counts.as_ref().map(|c| c.passed).unwrap_or(parsed.passed),
        errors: parsed.errors.iter().take(32).map(|s| clean(&crate::output::one_line(s, 512))).collect(),
        // A passive observation does not prove the checkout state in which
        // a command began or that a suggested repair was followed.
        ..Run::default()
    };
    state.record_run(&run)?;
    state.record(Did::Run { command: run.command.clone(), passed: exit == 0, failing: run.failing.len() })?;
    Ok(())
}

/// The files an edit tool changed: Claude Code's Edit, Write, MultiEdit and
/// NotebookEdit name one; Codex's apply_patch names them in the patch.
fn edited_files(tool: &str, input: &Value) -> Vec<String> {
    match tool {
        "Edit" | "Write" | "MultiEdit" => input["file_path"].as_str().map(|p| vec![p.to_string()]).unwrap_or_default(),
        "NotebookEdit" => input["notebook_path"].as_str().map(|p| vec![p.to_string()]).unwrap_or_default(),
        "apply_patch" => {
            let patch = input["command"].as_str().or_else(|| input["input"].as_str()).unwrap_or("");
            patch
                .lines()
                .filter_map(|l| {
                    ["*** Update File: ", "*** Add File: ", "*** Delete File: ", "*** Move to: "]
                        .iter()
                        .find_map(|p| l.strip_prefix(p))
                })
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The command's output and exit code (None: not said), as each agent
/// reports them: Claude Code gives stdout and stderr, and a failure as
/// "Exit code N" in `error`; Codex 0.162 gives the output alone, and other
/// versions what the model sees, which may be a list of texts with the
/// result as JSON inside one of them.
fn tool_output(event: &Value) -> (String, Option<i32>) {
    let mut text = String::new();
    let response = &event["tool_response"];
    collect(response, &mut text, 0);
    if let Some(e) = event["error"].as_str() {
        text.push_str(e);
    }
    // a failed command does not always come as PostToolUseFailure: Claude
    // Code gave `go test` failing with exit code 1 as a plain result
    let reported = |v: &Value| {
        ["exit_code", "exitCode"].into_iter().find_map(|k| v[k].as_i64().and_then(|n| i32::try_from(n).ok()))
    };
    let exit = reported(event)
        .or_else(|| reported(response))
        .or_else(|| event["error"].as_str().and_then(exit_in))
        .or_else(|| response.as_str().and_then(exit_in))
        .or((event["hook_event_name"].as_str() == Some("PostToolUseFailure")).then_some(1));
    (text, exit)
}

/// Output bodies are data. In particular, an example inside stdout is
/// never an exit code, even when the example is a serialized tool result.
fn collect(v: &Value, text: &mut String, depth: usize) {
    if depth > 8 {
        return;
    }
    match v {
        Value::String(s) => {
            let t = s.trim_start();
            match serde_json::from_str::<Value>(s) {
                Ok(inner @ (Value::Object(_) | Value::Array(_))) if t.starts_with(['{', '[']) => {
                    collect(&inner, text, depth + 1)
                }
                _ => {
                    text.push_str(s);
                    text.push('\n');
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect(x, text, depth + 1)),
        Value::Object(o) => {
            for (k, x) in o {
                match (k.as_str(), x) {
                    // labels, not output
                    ("exit_code" | "exitCode" | "type" | "chunk_id" | "id" | "status", _) => {}
                    _ => collect(x, text, depth + 1),
                }
            }
        }
        _ => {}
    }
}

/// Some clients supply a text envelope instead of structured status.
/// Only its leading, complete header qualifies; never search the body.
fn exit_in(text: &str) -> Option<i32> {
    let line = text.lines().next()?.trim();
    line.strip_prefix("Exit code ")
        .or_else(|| line.strip_prefix("Exit code: "))
        .or_else(|| line.strip_prefix("Process exited with code "))?
        .parse()
        .ok()
}

/// Whether a command line runs pg itself.
fn calls_pg(command: &str) -> bool {
    command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | '"' | '\''))
        .filter(|w| !w.is_empty())
        .any(|w| {
            let base = w.rsplit(['/', '\\']).next().unwrap_or(w);
            base == "pg" || base == "pg.exe"
        })
}

/// A hook of an agent ran: when, which, how long (pg doctor and the status
/// say whether the hooks fire, and how slow the slowest was this week).
fn hook_seen(state: &State, agent: &str, event: &str, ms: u64) {
    let now = crate::output::now();
    let _ = state.set(&format!("hooks:{agent}"), &format!("{now} {ms} {event}"));
    let slow_key = format!("hooks:{agent}:slow");
    let slow = state.get(&slow_key).unwrap_or_default();
    let mut parts = slow.split_whitespace();
    let (old_ms, old_at) = (
        parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0),
        parts.next().and_then(|v| v.parse::<i64>().ok()).unwrap_or(0),
    );
    if ms > old_ms || now - old_at > 7 * 86_400 {
        let _ = state.set(&slow_key, &format!("{ms} {now} {event}"));
    }
}

/// How the hooks fare, a line for each agent (Claude Code, Codex).
pub(super) fn seen_lines(state: &State) -> Vec<String> {
    let now = crate::output::now();
    let mut out = Vec::new();
    for (agent, name) in [("claude", "Claude Code"), ("codex", "Codex")] {
        let Some(last) = state.get(&format!("hooks:{agent}")) else { continue };
        let mut p = last.split_whitespace();
        let at = p.next().and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        let ms = p.next().unwrap_or("0");
        let event = p.next().unwrap_or("");
        let slow = state.get(&format!("hooks:{agent}:slow")).unwrap_or_default();
        let slow_ms = slow.split_whitespace().next().unwrap_or("0");
        out.push(format!(
            "hooks of {name}: last {} ({event}, {ms} ms); slowest this week {slow_ms} ms",
            crate::output::ago(at, now)
        ));
    }
    out
}

/// Appends to `<home>/hook.log`, starting it again when it grew too big.
fn log(line: &str) {
    let path: PathBuf = crate::project::Home::locate().root.join("hook.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_SIZE) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = writeln!(f, "{} {line}", now());
    }
}
