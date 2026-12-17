//! The code expert's eyes without hooks: after a command, a short pg in the
//! background looks at what changed in the code since the last commit and
//! which callers a change left as they were (code/ripple.rs); what it finds
//! waits in state.db for this conversation and is said at its next pg
//! command, whatever that is. No command waits for it.
//!
//! `PARAGMA_LOOK=now` looks at once, in the same process (tests);
//! `PARAGMA_LOOK=off` not at all.

use super::Context;
use crate::output::now;
use crate::project::Project;
use crate::state::{State, conversation};
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {}

/// A conversation is looked for at most this often (seconds).
pub const EVERY: i64 = 15;

fn pending_key(conv: &str) -> String {
    format!("look:pending:{conv}")
}

fn last_key(conv: &str) -> String {
    format!("look:at:{conv}")
}

/// The background look: what it finds waits for the conversation.
pub fn run(cx: &Context, _a: Args) -> Result<()> {
    let project = cx.need_project()?;
    look(cx, project)
}

fn look(cx: &Context, project: &Project) -> Result<()> {
    let conv = conversation::key();
    if conv.is_empty() {
        return Ok(());
    }
    crate::code::git::changed_ahead(cx.code_dirs(project), &cx.home);
    changed_code(cx, project, conv);
    let Some(code) = crate::code::notes::open(&cx.home, project)? else { return Ok(()) };
    let lines = super::ripple::warnings(project, &code, None, false);
    if lines.is_empty() {
        return Ok(());
    }
    let state = State::open(project)?;
    let key = pending_key(conv);
    let mut waiting: Vec<String> = state.get(&key).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    for l in lines {
        if !waiting.contains(&l) {
            waiting.push(l);
        }
    }
    state.set(&key, &serde_json::to_string(&waiting)?)
}

/// The autonomous mode is given the code's uncommitted change when it is
/// new since the last look (rules it may break, notes it may make wrong).
fn changed_code(cx: &Context, project: &Project, conv: &str) {
    let settings = crate::decide::settings::Settings::load(&cx.home);
    if !settings.works(&project.name, "code", "code") {
        return;
    }
    let mut diff = String::new();
    let private = crate::project::personal::ProjectBoundary::new(&cx.home.root);
    for dir in cx.code_dirs(project) {
        diff.push_str(&crate::code::git::outbound_diff(&dir, &private));
        if diff.len() > 20_000 {
            break;
        }
    }
    if diff.trim().is_empty() {
        return;
    }
    let Ok(state) = State::open(project) else { return };
    let hash = format!("{:x}", crate::code::parse::hash(&diff));
    if state.get("decide:diff").as_deref() == Some(hash.as_str()) {
        return;
    }
    let _ = state.set("decide:diff", &hash);
    let cut: String = diff.chars().take(12_000).collect();
    crate::decide::queue(
        &cx.home,
        project,
        "change",
        serde_json::json!({
            "diff": cut,
            "conversation": conv,
            "source_scope": private.source_scope_key(),
        }),
    );
}

/// After a command: a look in the background, when the project has code
/// and this conversation was not looked for in the last `EVERY` seconds.
pub fn start(cx: &Context, project: &Project) {
    let conv = conversation::key();
    if conv.is_empty() || cx.code_dirs(project).is_empty() {
        return;
    }
    let mode = std::env::var("PARAGMA_LOOK").unwrap_or_default();
    if mode == "off" {
        return;
    }
    let Ok(state) = State::open(project) else { return };
    let at = now();
    let last = state.get(&last_key(conv)).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    if mode != "now" && at - last < EVERY {
        return;
    }
    let _ = state.set(&last_key(conv), &at.to_string());
    if mode == "now" {
        let _ = look(cx, project);
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let mut c = std::process::Command::new(exe);
    c.args(["-p", &project.name, "look"])
        .current_dir(&cx.cwd)
        .env("PARAGMA_HOME", &cx.home.root)
        .env("PARAGMA_SESSION", conv)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _ = crate::sync::detach(&mut c);
}

/// A line for a conversation's next pg command (or hook), once.
pub fn say_later(state: &State, conv: &str, line: &str) -> Result<()> {
    if conv.is_empty() {
        return Ok(());
    }
    let key = pending_key(conv);
    let mut waiting: Vec<String> = state.get(&key).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    if !waiting.iter().any(|l| l == line) {
        waiting.push(line.to_string());
    }
    state.set(&key, &serde_json::to_string(&waiting)?)
}

/// What the looks found for this conversation and it was not told yet;
/// taken, so each is said once.
pub fn pending(state: &State) -> Vec<String> {
    let conv = conversation::key();
    if conv.is_empty() {
        return Vec::new();
    }
    let key = pending_key(conv);
    let Some(v) = state.get(&key) else { return Vec::new() };
    let _ = state.set(&key, "[]");
    serde_json::from_str(&v).unwrap_or_default()
}
