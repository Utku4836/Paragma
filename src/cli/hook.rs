//! Paragma's opt-in hooks: an agent calls `pg hook <agent>` at the moments
//! of a conversation, with the event as JSON. pg answers with what memory
//! holds for that moment (hook/say.rs), or with nothing, and notes what was
//! edited and run. It never blocks, never fails the agent, and stays silent
//! rather than late. No message or payload is kept or logged.
mod agents;
pub(super) mod guard;
pub(super) mod say;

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
    /// The agent calling: claude, codex, antigravity or opencode
    agent: String,
}

pub use agents::Agent;
use say::Said;

/// An oversized notification is ignored, not partly accepted.
const MAX_FRAME: usize = 64 * 1024 * 1024;
/// ... and of one that is not looked at for keys on their way into a file.
const MAX_OTHER: usize = 256 * 1024;
const LOG_SIZE: u64 = 200_000;
/// Earlier runs of a command looked at, to see what it fixed.
const HISTORY: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Event {
    Open,
    Message,
    Subagent,
    BeforeTool,
    Tool,
    ToolFailed,
    Stop,
}

impl Event {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "SessionStart" => Self::Open,
            "UserPromptSubmit" => Self::Message,
            "SubagentStart" => Self::Subagent,
            "PreToolUse" => Self::BeforeTool,
            "PostToolUse" => Self::Tool,
            "PostToolUseFailure" => Self::ToolFailed,
            "Stop" => Self::Stop,
            _ => return None,
        })
    }
}

pub fn run(a: Args) -> Result<()> {
    let Some(agent) = Agent::named(&a.agent) else {
        bail!("pg hook claude|codex|antigravity|opencode, not {:?}", a.agent)
    };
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
                "said"
            }
            Ok(None) => "quiet",
            // the agent goes on without it; pg doctor says why it was so
            Err(e) => {
                let (why, _) = crate::record::secrets::mask(&crate::output::error_text(&e));
                log(&format!("{} {FAILED}{}", agent.id(), crate::output::one_line(&why, 300)));
                "ignored"
            }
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
    for (agent, label) in Agent::ALL.map(|a| (a.id(), a.name())) {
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
    let event = agent.event(serde_json::from_str(input)?);
    let Some(name) = event["hook_event_name"].as_str() else { return Ok(None) };
    let Some(kind) = Event::parse(name) else { return Ok(None) };
    if kind != Event::BeforeTool && input.len() > MAX_OTHER {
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
    if matches!(kind, Event::BeforeTool | Event::Tool | Event::ToolFailed)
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
    // what the agent's program says to it is no message of the user's
    if kind == Event::Message && from_the_program(event["prompt"].as_str().unwrap_or("")) {
        return Ok(None);
    }
    let here = unique_project(&home, &cwd);
    if kind == Event::Message
        && let Some(session) = id(&event["session_id"])
    {
        let _ = crate::state::held::message(&home, &conversation::of_agent(agent.id(), session));
    }
    // in a folder of no project, or of several: the one this conversation
    // opened by name
    let followed = here.is_none();
    let opened = || {
        let follows = kind == Event::Message || kind == Event::Open && event["source"] == "compact";
        let session = id(&event["session_id"]).filter(|_| follows)?;
        home.project(&crate::state::opened::of(&home, &conversation::of_agent(agent.id(), session))?)
    };
    let Some(project) = here.or_else(opened) else {
        // no project here: the owner is still the owner
        let settings = crate::settings::Settings::load(&home);
        if let Some(session) = id(&event["session_id"]) {
            let conversation = conversation::of_agent(agent.id(), session);
            let (say, stop) = ruled(&home, &settings, kind, &event, &conversation, &cwd);
            if let Some(s) = stop {
                return Ok(Some(agent.stop(&s.text)));
            }
            if let Some(s) = say.filter(|_| agent.hears_tools()) {
                return Ok(Some(agent.reply(name, &s.text, None)));
            }
            let message = event["prompt"].as_str().unwrap_or("").trim().to_string();
            if kind == Event::Message && !message.is_empty() && say::Room::of(&settings.mode).is_some() {
                let (root, personal) = (home.root.clone(), settings.personal);
                let told = crate::state::held::given(&home, &conversation);
                let near = in_time(move || {
                    let home = Home { root };
                    let own = if personal { say::personal(&home, &told, &message).unwrap_or(None) } else { None };
                    Ok(join(own, say::from_anywhere(&home, &told, &message)?))
                });
                let Some(s) = near else { return Ok(None) };
                crate::state::held::give(&home, &conversation, &s.ids)?;
                let shown = settings.show_given.then(|| s.shown());
                return Ok(Some(agent.reply(name, &s.text, shown.as_deref())));
            }
        }
        let fresh = kind == Event::Open && event["source"] != "resume";
        let lines = match say::Room::of(&settings.mode) {
            Some(_) if fresh => {
                let mut lines = match settings.personal {
                    true => super::personal::card_of(&home, super::personal::CARD),
                    false => Vec::new(),
                };
                lines.extend(elsewhere(&home, &cwd));
                lines
            }
            _ => Vec::new(),
        };
        return Ok((!lines.is_empty()).then(|| agent.reply(name, &format!("Paragma: {}", lines.join("\n")), None)));
    };
    let Some(session) = id(&event["session_id"]) else { return Ok(None) };
    if std::env::set_current_dir(&cwd).is_err() {
        return Ok(None);
    }
    // SAFETY: pg hook is a standalone process; no worker has been started.
    unsafe { std::env::set_var("PARAGMA_SESSION", conversation::of_agent(agent.id(), session)) };
    let mut cx = Context { home, project: Some(project.clone()), budget: 1200, cwd };
    let started = std::time::Instant::now();
    let state = if kind == Event::Open { State::open(&project)? } else { State::open_for_hook(&project)? };
    // the same delivery twice is answered once
    if let Some(key) = receipt(agent, name, &event) {
        let tx = rusqlite::Transaction::new_unchecked(state.conn(), rusqlite::TransactionBehavior::Immediate)?;
        let first = claim(&tx, &key)?;
        tx.commit()?;
        if !first {
            return Ok(None);
        }
    }
    let settings = crate::settings::Settings::load(&cx.home);
    let room = say::Room::of(&settings.mode);
    // given already in this conversation, or muted by the user
    let told = || -> Result<std::collections::HashSet<String>> {
        let mut told = state.given()?;
        if let Ok(text) = crate::project::files::read_text(&project.note_file(crate::project::plan::FILE)) {
            told.extend(crate::project::plan::kept_back(&crate::note::Note::parse(&text)));
        }
        Ok(told)
    };
    let personal = settings.personal;
    // in every mode: a key does not go into the code
    let mut stopped = (kind == Event::BeforeTool)
        .then(|| {
            let keys = crate::project::env::everywhere(&project, &cx.code_dirs(&project));
            guard::stops(event["tool_name"].as_str().unwrap_or(""), &event["tool_input"], &keys, &cx.cwd)
        })
        .flatten();
    // the owner's rule for a command, right before it runs
    let mut rule = None;
    if stopped.is_none() {
        let (say, stop) = ruled(&cx.home, &settings, kind, &event, conversation::key(), &cx.cwd);
        if let Some(s) = stop {
            state.give(&s.ids)?;
            state.log_given(&s.ids.iter().cloned().zip(s.why.iter().cloned()).collect::<Vec<_>>())?;
            stopped = Some(s.text);
        } else if agent.hears_tools() {
            rule = say;
        }
    }
    let said = match (kind, room) {
        // observed all the same; nothing is said unasked
        (Event::Tool | Event::ToolFailed, None) => {
            observe_tool(&cx, &project, &state, &event, kind, agent == Agent::Claude && kind == Event::Tool)?;
            None
        }
        (Event::BeforeTool, _) if stopped.is_some() => None,
        (_, None) => None,
        (Event::Open, Some(room)) => {
            let source = event["source"].as_str().unwrap_or("startup");
            if !["startup", "resume", "clear", "compact"].contains(&source) {
                return Ok(None); // a fork holds its brief already
            }
            if source == "compact" {
                state.forget_given()?; // what was given is gone from its context
            }
            cx.budget = room.brief;
            if !followed {
                super::copy_skills(&cx, &project);
            }
            crate::advisor::settle(&cx.home, &project, &cx.code_dirs(&project), &settings);
            let mut text = session_start(&cx, &project, source == "compact", followed)?;
            if source == "compact" && personal {
                text.push_str(&format!("\n{}", super::personal::AFTER_SUMMARY));
            }
            Some(Said { text, ..Said::default() })
        }
        (Event::Message, Some(room)) => {
            let message = event["prompt"].as_str().unwrap_or("").trim().to_string();
            let again = event["again"] == true;
            let new = !message.is_empty() && (!again || state.say_once(&message_key(&message))?);
            let told = told()?;
            // an agent that takes nothing at an edit hears it now
            let files = if again { state.my_edits()? } else { Vec::new() };
            let ask = if new && personal { super::personal::reminder(&cx.home, &state).unwrap_or(None) } else { None };
            let advisor = crate::advisor::chosen(&settings).filter(|_| new).and_then(|provider| {
                let keys = crate::project::env::everywhere(&project, &cx.code_dirs(&project));
                provider.key(&keys).map(|key| (provider, key.clone()))
            });
            let advisor = advisor.filter(|_| !crate::advisor::resting(&cx.home));
            let wait = if advisor.is_some() { ADVISED } else { std::time::Duration::ZERO };
            let (home, project) = (Home { root: cx.home.root.clone() }, project.clone());
            let near = in_time_and(wait, move |so_far| {
                let files: Vec<String> = files.iter().flat_map(|f| as_noted(&project, f)).collect();
                let edits = if files.is_empty() { None } else { say::for_files(&project, &told, room, &files, "")? };
                if !new {
                    return Ok(edits);
                }
                let own = if personal { say::personal(&home, &told, &message).unwrap_or(None) } else { None };
                let all = |near: Option<Said>| join(join(own.clone(), near), edits.clone());
                let near = all(say::for_message(&home, &project, &told, room, &message, None)?);
                let Some(advisor) = advisor else { return Ok(near) };
                // what the search found by itself holds until the advisor
                // has answered, and when it does not
                so_far(near.clone());
                match say::weighed(&home, &project, &advisor, &message) {
                    Some(advice) => Ok(all(say::for_message(&home, &project, &told, room, &message, Some(advice))?)),
                    None => Ok(near),
                }
            });
            join(near, ask.map(|text| Said { text, ..Said::default() }))
        }
        (Event::Subagent, Some(room)) => {
            let project = project.clone();
            in_time(move || say::for_subagent(&project, room))
        }
        (Event::BeforeTool, Some(room)) if agent.hears_tools() => {
            let tool = event["tool_name"].as_str().unwrap_or("");
            let files: Vec<String> = edited_files(tool, &event["tool_input"])
                .into_iter()
                .take(64)
                .filter_map(|f| local_label(&cx, &project, &f))
                .flat_map(|f| as_noted(&project, &f))
                .collect();
            let (project, told, text) = (project.clone(), told()?, edit_text(&event["tool_input"]));
            if files.is_empty() { rule } else { in_time(move || say::for_files(&project, &told, room, &files, &text)) }
        }
        (Event::Tool | Event::ToolFailed, Some(_)) => {
            // Claude Code reports a failed command as a failure: this one went well
            let went_well = agent == Agent::Claude && kind == Event::Tool;
            let Observed { errors, command, failing, fixed } =
                observe_tool(&cx, &project, &state, &event, kind, went_well)?;
            let (project, told) = (project.clone(), told()?);
            let home = Home { root: cx.home.root.clone() };
            if !agent.hears_tools() {
                None
            } else if let Some((tests, error)) = fixed {
                in_time(move || say::for_a_fix(&project, &tests, &error))
            } else if errors.is_empty() {
                others_there(&state)?
            } else {
                let said = in_time(move || say::for_errors(&home, &project, &told, &errors));
                if let Some(id) = said.as_ref().and_then(|s| s.ids.first()) {
                    state.fix_shown(id, &command, &failing)?; // whether it helped shows later
                }
                said
            }
        }
        (Event::BeforeTool | Event::Stop, _) => None,
    };
    if let Some(s) = said.as_ref().filter(|_| kind != Event::Subagent) {
        state.give(&s.ids)?;
        state.log_given(&s.ids.iter().cloned().zip(s.why.iter().cloned()).collect::<Vec<_>>())?;
    }
    hook_seen(&state, agent.id(), name, started.elapsed().as_millis() as u64);
    if matches!(kind, Event::Open | Event::Stop) {
        crate::sync::trigger(&cx.home);
    }
    if let Some(why) = stopped {
        return Ok(Some(agent.stop(&why)));
    }
    Ok(said.map(|s| {
        let shown = (settings.show_given && !s.ids.is_empty() && kind != Event::Subagent).then(|| s.shown());
        agent.reply(name, &s.text, shown.as_deref())
    }))
}

/// The longest an agent waits for memory: later than this, pg is silent.
const PATIENCE: std::time::Duration = std::time::Duration::from_millis(750);

/// What the advisor may take on top (advisor.rs gives it a little less).
const ADVISED: std::time::Duration = std::time::Duration::from_millis(1300);

fn patience() -> std::time::Duration {
    // a busy test machine needs longer
    std::env::var("PARAGMA_PATIENCE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(PATIENCE, std::time::Duration::from_millis)
}

/// The owner's rules for the command about to run: what is said, and why it
/// stops. In a mode where nothing is said unasked, only what stops.
fn ruled(
    home: &Home,
    settings: &crate::settings::Settings,
    kind: Event,
    event: &Value,
    conversation: &str,
    here: &Path,
) -> (Option<Said>, Option<Said>) {
    if kind != Event::BeforeTool || !settings.personal || !runs_a_line(event["tool_name"].as_str().unwrap_or("")) {
        return (None, None);
    }
    let line = event["tool_input"]["command"].as_str().unwrap_or("");
    let only_stops = say::Room::of(&settings.mode).is_none();
    say::before(home, conversation, line, here, only_stops).unwrap_or((None, None))
}

/// Whether a tool runs a command line.
fn runs_a_line(tool: &str) -> bool {
    matches!(tool, "Bash" | "PowerShell")
}

/// What `look` finds, when it finds it in time. The process ends right
/// after: a late look ends with it.
fn in_time(look: impl FnOnce() -> Result<Option<Said>> + Send + 'static) -> Option<Said> {
    in_time_and(std::time::Duration::ZERO, |_| look())
}

/// The same for a look in two steps: what it hands over on the way has to be
/// there in time, the rest may take `more`. Late, the first step counts.
fn in_time_and(
    more: std::time::Duration,
    look: impl FnOnce(&dyn Fn(Option<Said>)) -> Result<Option<Said>> + Send + 'static,
) -> Option<Said> {
    let (send, answer) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    std::thread::spawn(move || {
        let found = look(&|so_far| {
            let _ = send.send((false, Ok(so_far)));
        });
        send.send((true, found))
    });
    let (last, first) = answer.recv_timeout(patience()).ok()?;
    let first = first.ok()?;
    if last {
        return first;
    }
    match answer.recv_timeout((patience() + more).saturating_sub(started.elapsed())) {
        Ok((_, Ok(whole))) => whole,
        _ => first,
    }
}

/// Whether a message is only what the agent's program put in, by its form:
/// nothing but blocks in tags of two or more words, as
/// `<task-notification>...</task-notification>`.
fn from_the_program(message: &str) -> bool {
    let mut rest = message.trim();
    if rest.is_empty() {
        return false;
    }
    while !rest.is_empty() {
        let block = || {
            let (tag, _) = rest.strip_prefix('<')?.split_once('>')?;
            let name = tag.split_whitespace().next()?;
            let word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
            if !name.contains('-') || !name.split('-').all(word) {
                return None;
            }
            let end = format!("</{name}>");
            Some(rest[rest.find(&end)? + end.len()..].trim_start())
        };
        match block() {
            Some(after) => rest = after,
            None => return false,
        }
    }
    true
}

/// What an agent in a folder of no project is told: memory is there all the
/// same, also for work that is no code.
fn elsewhere(home: &Home, cwd: &Path) -> Option<String> {
    let mut here = Links::load(home).projects_of(cwd);
    here.retain(|p| home.project(p).is_some());
    if let [one] = &here[..] {
        return Some(format!("this folder is linked to project {one}: pg open gives its brief"));
    }
    if here.len() > 1 {
        return Some(format!(
            "several projects are linked to this folder: {}. None is taken for the work here: pg open <name> with the one it is, and its notes come",
            here.join(", ")
        ));
    }
    let mut names: Vec<String> = home.projects().into_iter().map(|p| p.name).collect();
    if names.is_empty() {
        return None;
    }
    let more = names.len().saturating_sub(super::NAMED);
    names.truncate(super::NAMED);
    Some(format!(
        "this folder belongs to no project. When the user speaks of earlier work, or there is something to keep: pg find \"<topic>\" looks in all, pg open <name> takes up one or makes a new one, and what you write next goes there. Projects: {}{}",
        names.join(", "),
        if more > 0 { format!(" (+{more}: pg ls)") } else { String::new() }
    ))
}

fn join(a: Option<Said>, b: Option<Said>) -> Option<Said> {
    match (a, b) {
        (Some(mut a), Some(b)) => {
            a.text = format!("{}\n{}", a.text, b.text);
            a.ids.extend(b.ids);
            a.why.extend(b.why);
            Some(a)
        }
        (a, b) => a.or(b),
    }
}

/// A message is known again by its digest: its words are not kept.
fn message_key(message: &str) -> String {
    format!("message:{}", crate::project::files::digest(message.as_bytes()))
}

/// A file below a code folder as notes name it: with and without the
/// folder's name before it.
fn as_noted(project: &Project, label: &str) -> [String; 2] {
    [label.to_string(), format!("{}/{label}", project.name)]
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

fn session_start(cx: &Context, project: &Project, compacted: bool, followed: bool) -> Result<String> {
    let brief = super::open::brief_at_start(cx, project, compacted)?;
    let whose = if followed { "this conversation opened" } else { "this folder belongs to" };
    Ok(format!(
        "Paragma: {whose} project {}. Its brief, as `pg open` gives it (no need to run it again):\n{brief}",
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

/// A failed command as far as memory may help with it.
#[derive(Default)]
struct Observed {
    errors: Vec<String>,
    command: String,
    failing: Vec<String>,
    /// Tests that pass again, and the error they failed with.
    fixed: Option<(Vec<String>, String)>,
}

/// Notes what a tool did, and gives the error lines of a failed command.
/// Local observations only. A statusless diagnostic never becomes a skill
/// suggestion or a passing/failing run on the strength of its text alone.
fn observe_tool(
    cx: &Context,
    project: &Project,
    state: &State,
    event: &Value,
    kind: Event,
    went_well: bool,
) -> Result<Observed> {
    let tool = event["tool_name"].as_str().unwrap_or("");
    if matches!(tool, "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "apply_patch") {
        if kind == Event::ToolFailed || event["tool_response"]["is_error"] == true || !event["error"].is_null() {
            return Ok(Observed::default());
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
        return Ok(Observed::default());
    }
    if tool == "Read"
        && kind == Event::Tool
        && let Some(f) = event["tool_input"]["file_path"].as_str().filter(|p| is_document(p))
        && let Some(file) = local_label(cx, project, f)
    {
        state.record(Did::ReadFile { file })?;
    }
    if tool != "Bash" {
        return Ok(Observed::default());
    }
    let command = event["tool_input"]["command"].as_str().unwrap_or("").trim();
    if command.is_empty() || command.len() > 4096 || calls_pg(command) {
        return Ok(Observed::default());
    }
    let (output, exit) = tool_output(event);
    let parsed = parse::parse(&output);
    let failed = !parsed.failed.is_empty() || parse::suite_failed(&output, &parsed);
    // Without an exit code (Codex may leave it out) a failing suite says it
    // by itself: worth its known fix, but no run to keep.
    let Some(exit) = exit.or((went_well && !failed).then_some(0)) else {
        return Ok(if failed {
            Observed {
                errors: parsed.errors.into_iter().take(32).collect(),
                command: crate::testrun::normalized(command),
                failing: parsed.failed.into_iter().take(128).collect(),
                fixed: None,
            }
        } else {
            Observed::default()
        });
    };
    let tests = failed || parsed.passed > 0 || parse::suite_passed(&output, &parsed);
    if !tests && (exit == 0 || parsed.errors.is_empty()) {
        return Ok(Observed::default());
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
    let mut fixed = None;
    if exit == 0 && !failed {
        let history = state.runs(Some(&run.command), HISTORY)?;
        let tests = crate::testrun::judge(&run, &history).fixed;
        state.tests_fixed(&run.command, &tests)?;
        let error = history.first().and_then(|r| r.errors.iter().find(|l| crate::record::says_something(l)).cloned());
        fixed = error.filter(|_| !tests.is_empty()).map(|e| (tests, e));
    }
    state.record_run(&run)?;
    state.record(Did::Run { command: run.command.clone(), passed: exit == 0, failing: run.failing.len() })?;
    Ok(if exit == 0 && !failed {
        Observed { fixed, ..Observed::default() }
    } else {
        Observed { errors: run.errors, command: run.command, failing: run.failing, fixed: None }
    })
}

/// Another conversation at work on a file this one just changed, said once.
fn others_there(state: &State) -> Result<Option<Said>> {
    let now = now();
    let facts = crate::kernel::Facts {
        now,
        me: conversation::key().to_string(),
        journal: state.journal(now - crate::kernel::conversations::HOLD)?,
        folders: state.folders(now - crate::kernel::conversations::HOLD)?,
        said: state.said()?,
        ..Default::default()
    };
    let hints = crate::kernel::conversations::same_files(&facts);
    let new: Vec<_> = hints.into_iter().filter(|h| !facts.said.contains(&h.key)).collect();
    state.say(&new.iter().map(|h| h.key.clone()).collect::<Vec<_>>())?;
    let lines: Vec<String> = new.into_iter().map(|h| h.text).collect();
    Ok((!lines.is_empty()).then(|| Said { text: format!("Paragma: {}", lines.join("\n")), ..Said::default() }))
}

/// What an edit takes out and puts in.
fn edit_text(input: &Value) -> String {
    let mut out = String::new();
    for key in ["old_string", "new_string", "content", "new_source", "command"] {
        out.push_str(input[key].as_str().unwrap_or(""));
        out.push('\n');
    }
    for e in input["edits"].as_array().into_iter().flatten() {
        out.push_str(&edit_text(e));
    }
    out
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

/// When a hook of this agent ran last in the project.
pub fn last_ran(state: &State, agent: &str) -> Option<i64> {
    state.get(&format!("hooks:{agent}"))?.split_whitespace().next()?.parse().ok()
}

/// How the hooks fare, a line for each agent.
pub(super) fn seen_lines(state: &State) -> Vec<String> {
    let now = crate::output::now();
    let mut out = Vec::new();
    for (agent, name) in Agent::ALL.map(|a| (a.id(), a.name())) {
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

/// What stands before the reason in the log of a hook that failed.
const FAILED: &str = "failed: ";

/// The last hooks that failed in a week, as lines to print.
pub(super) fn failures(home: &Home) -> Vec<String> {
    const SHOWN: usize = 5;
    const WEEK: i64 = 7 * 86_400;
    let text = std::fs::read_to_string(home.root.join("hook.log")).unwrap_or_default();
    let line = |l: &str| {
        let (at, rest) = l.split_once(' ')?;
        let (agent, why) = rest.split_once(FAILED)?;
        let at: i64 = at.parse().ok().filter(|at| now() - at < WEEK)?;
        Some(format!("a hook of {} failed {}: {why}", agent.trim(), crate::output::ago(at, now())))
    };
    let all: Vec<String> = text.lines().filter_map(line).collect();
    all[all.len().saturating_sub(SHOWN)..].to_vec()
}

/// Appends to `<home>/hook.log`, starting it again when it grew too big.
fn log(line: &str) {
    let path: PathBuf = crate::project::Home::locate().root.join("hook.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_SIZE) {
        let _ = crate::safe::remove(&path);
    }
    if let Ok(mut f) = crate::safe::log_file(&path) {
        use std::io::Write;
        let _ = writeln!(f, "{} {line}", now());
    }
}
