//! Paragma's hooks in the agents' own settings: put in place, brought up to
//! date, taken out. Every other hook and setting stays as it is, in its
//! order.
//!
//! Claude Code: `~/.claude/settings.json` (every conversation) or
//! `<folder>/.claude/settings.local.json` (that folder, not shared through
//! git). Codex: `~/.codex/hooks.json` or `<folder>/.codex/hooks.json`.
//! Antigravity: `~/.gemini/config/hooks.json` or
//! `<folder>/.agents/hooks.json`, as one entry named "paragma". OpenCode: a
//! plugin file of pg's own, `plugins/paragma.js`.

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// The agents with hooks Paragma can use.
pub const AGENTS: &[&str] = &["claude", "codex", "antigravity", "opencode"];

/// OpenCode's plugin; {{pg}} is the program it runs.
const PLUGIN: &str = include_str!("opencode.js");
/// Pg's entry in Antigravity's file.
const ENTRY: &str = "paragma";

/// The events Paragma answers, with the matcher each needs.
fn events(agent: &str) -> &'static [(&'static str, Option<&'static str>)] {
    match agent {
        "claude" => &[
            ("SessionStart", Some("startup|resume|clear|compact")),
            ("UserPromptSubmit", None),
            ("SubagentStart", None),
            ("PreToolUse", Some("Bash|PowerShell|Edit|Write|MultiEdit|NotebookEdit")),
            ("PostToolUse", Some("Bash|Edit|Write|MultiEdit|NotebookEdit")),
            ("PostToolUseFailure", Some("Bash")),
            ("Stop", None),
        ],
        "antigravity" => &[
            ("SessionStart", None),
            ("PreInvocation", None),
            ("PreToolUse", Some("run_command|write_file|edit_file")),
            ("PostToolUse", Some("run_command|write_file|edit_file")),
            ("Stop", None),
        ],
        _ => &[
            ("SessionStart", Some("startup|resume|clear|compact")),
            ("UserPromptSubmit", None),
            ("SubagentStart", None),
            ("PreToolUse", Some("Bash|apply_patch")),
            ("PostToolUse", Some("Bash|apply_patch")),
            ("Stop", None),
        ],
    }
}

/// Seconds an agent waits for a hook.
const TIMEOUT: u64 = 30;

/// Where the agent reads hooks: every conversation (`folder` None) or one
/// folder's.
pub fn file(agent: &str, folder: Option<&Path>) -> PathBuf {
    match (agent, folder) {
        ("claude", None) => super::claude_home().join("settings.json"),
        ("claude", Some(f)) => f.join(".claude").join("settings.local.json"),
        ("antigravity", None) => super::home().join(".gemini").join("config").join("hooks.json"),
        ("antigravity", Some(f)) => f.join(".agents").join("hooks.json"),
        ("opencode", None) => super::home().join(".config").join("opencode").join("plugins").join("paragma.js"),
        ("opencode", Some(f)) => f.join(".opencode").join("plugins").join("paragma.js"),
        (_, None) => super::codex_home().join("hooks.json"),
        (_, Some(f)) => f.join(".codex").join("hooks.json"),
    }
}

/// What a change did to the file.
#[derive(Debug, PartialEq)]
pub enum Change {
    Written,
    Unchanged,
}

/// Puts Paragma's hooks into the file (made when missing), replacing the
/// ones an earlier pg put there. `exe`: the pg the hooks run.
pub fn install(agent: &str, path: &Path, exe: &Path) -> Result<Change> {
    if is_plugin(path) {
        return install_plugin(path, exe);
    }
    let before = read(path)?;
    let mut doc = before.clone();
    if agent == "antigravity" {
        doc[ENTRY] = entry(exe);
        return write_if_changed(path, &before, &doc);
    }
    let hooks = hooks_object(&mut doc, path)?;
    take_out(hooks);
    for (event, matcher) in events(agent) {
        let mut group = Map::new();
        if let Some(m) = matcher {
            group.insert("matcher".into(), json!(m));
        }
        group.insert("hooks".into(), json!([handler(agent, exe)]));
        let list = hooks.entry(*event).or_insert_with(|| json!([]));
        match list.as_array_mut() {
            Some(a) => a.push(Value::Object(group)),
            None => bail!("{}: hooks.{event} is not a list", path.display()),
        }
    }
    write_if_changed(path, &before, &doc)
}

/// Takes Paragma's hooks out of the file; other hooks stay.
pub fn remove(path: &Path) -> Result<Change> {
    if !path.is_file() {
        return Ok(Change::Unchanged);
    }
    if is_plugin(path) {
        if !installed(path) {
            return Ok(Change::Unchanged); // a file of that name, but not pg's
        }
        crate::safe::remove(path)?;
        return Ok(Change::Written);
    }
    let before = read(path)?;
    let mut doc = before.clone();
    if is_entry(&doc[ENTRY]) {
        doc.as_object_mut().map(|o| o.remove(ENTRY));
        return write_if_changed(path, &before, &doc);
    }
    let hooks = hooks_object(&mut doc, path)?;
    take_out(hooks);
    if hooks.is_empty() {
        doc.as_object_mut().map(|o| o.remove("hooks"));
    }
    write_if_changed(path, &before, &doc)
}

/// Whether hooks can be written into this file: known before anything else
/// is set up, so that a set-up is not left half done.
pub fn check(path: &Path) -> Result<()> {
    if is_plugin(path) { Ok(()) } else { read(path).map(drop) }
}

/// Whether the file cannot be read as JSON and yet names pg's hook: whether
/// they are set up cannot be told, nor can they be taken out.
pub fn unreadable(path: &Path) -> bool {
    !is_plugin(path)
        && read(path).is_err()
        && std::fs::read_to_string(path).is_ok_and(|t| t.contains("pg") && t.contains("hook"))
}

/// Whether the file holds Paragma's hooks.
pub fn installed(path: &Path) -> bool {
    if is_plugin(path) {
        return std::fs::read_to_string(path).is_ok_and(|t| t.starts_with(PLUGIN.lines().next().unwrap_or("")));
    }
    let Ok(doc) = read(path) else { return false };
    if is_entry(&doc[ENTRY]) {
        return true;
    }
    doc["hooks"].as_object().is_some_and(|h| {
        h.values()
            .filter_map(Value::as_array)
            .flatten()
            .any(|g| g["hooks"].as_array().is_some_and(|l| l.iter().any(ours)))
    })
}

/// The command line in the file that runs pg, as the agent runs it.
pub fn command(agent: &str, path: &Path) -> Option<Vec<String>> {
    if is_plugin(path) {
        let text = std::fs::read_to_string(path).ok()?;
        let exe = text.lines().find_map(|l| l.trim().strip_prefix("const PG = "))?;
        let exe: String = serde_json::from_str(exe.trim_end_matches(';')).ok()?;
        return Some(vec![exe, "hook".into(), agent.into()]);
    }
    let doc = read(path).ok()?;
    let events = if agent == "antigravity" { &doc[ENTRY] } else { &doc["hooks"] };
    let groups: Vec<&Value> = events.as_object()?.values().filter_map(Value::as_array).flatten().collect();
    let h = groups
        .iter()
        .flat_map(|g| g["hooks"].as_array().map_or_else(|| vec![*g], |l| l.iter().collect()))
        .find(|h| ours(h))?;
    let program = h["command"].as_str()?;
    Some(match h["args"].as_array().filter(|a| !a.is_empty()) {
        Some(args) => {
            std::iter::once(program).chain(args.iter().filter_map(Value::as_str)).map(str::to_string).collect()
        }
        None => program.split_whitespace().map(str::to_string).collect(),
    })
}

fn is_plugin(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "js")
}

fn install_plugin(path: &Path, exe: &Path) -> Result<Change> {
    if path.is_file() && !installed(path) {
        bail!("{} is not Paragma's; it was left as it is", path.display());
    }
    // as a JavaScript string: backslashes and quotes escaped
    let exe = serde_json::to_string(&exe.to_string_lossy())?;
    let text = PLUGIN.replace("\"{{pg}}\"", &exe);
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(Change::Unchanged);
    }
    crate::project::files::write_settings(path, text.as_bytes())?;
    Ok(Change::Written)
}

/// Pg's entry in Antigravity's file: its events, each running pg.
fn entry(exe: &Path) -> Value {
    let run = handler("antigravity", exe);
    let mut out = Map::new();
    for (event, matcher) in events("antigravity") {
        let what = match matcher {
            Some(m) => json!([{ "matcher": m, "hooks": [run] }]),
            None => json!([run]),
        };
        out.insert(event.to_string(), what);
    }
    Value::Object(out)
}

/// Whether an entry of that name runs pg, so is pg's own.
fn is_entry(entry: &Value) -> bool {
    entry.as_object().is_some_and(|o| {
        o.values()
            .filter_map(Value::as_array)
            .flatten()
            .any(|g| ours(g) || g["hooks"].as_array().is_some_and(|l| l.iter().any(ours)))
    })
}

/// How the agent runs pg. Claude Code runs a program with its arguments as
/// given (no shell on the way); the others run a command line, in whichever
/// shell, so the path goes without quotes and with forward slashes, which
/// cmd, PowerShell and sh all read the same.
fn handler(agent: &str, exe: &Path) -> Value {
    let exe_s = exe.to_string_lossy().replace('\\', "/");
    if agent == "claude" {
        return json!({ "type": "command", "command": exe_s, "args": ["hook", "claude"], "timeout": TIMEOUT });
    }
    // a path with spaces would need quotes, which shells read differently
    let program = if exe_s.contains(' ') { "pg".to_string() } else { exe_s };
    json!({ "type": "command", "command": format!("{program} hook {agent}"), "timeout": TIMEOUT })
}

/// A hook pg put in place: it runs `pg hook <agent>`.
fn ours(h: &Value) -> bool {
    if h["type"] != "command" {
        return false;
    }
    let Some(command) = h["command"].as_str() else { return false };
    let exe = if let Some(a) = h["args"].as_array().filter(|a| !a.is_empty()) {
        // The program and arguments are separate, including program paths
        // with spaces. Extra flags/user wrappers are not Paragma-owned.
        if a.len() != 2 || a[0] != "hook" || !a[1].as_str().is_some_and(|id| AGENTS.contains(&id)) {
            return false;
        }
        command
    } else {
        // Match only the literal generated shell command, not a larger
        // user-owned command or pipeline merely mentioning it.
        let mut words = command.split_whitespace();
        let Some(exe) = words.next() else { return false };
        if words.next() != Some("hook")
            || !words.next().is_some_and(|id| AGENTS.contains(&id))
            || words.next().is_some()
        {
            return false;
        }
        exe
    };
    let base = exe.rsplit(['/', '\\']).next().unwrap_or(exe).to_ascii_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    if base == "pg" {
        return true;
    }
    // Public package names and the pre-0.9.7 win32 spelling.
    let mut parts = base.split('-');
    parts.next() == Some("pg")
        && matches!(parts.next(), Some("linux" | "darwin" | "windows" | "win32"))
        && matches!(parts.next(), Some("arm64" | "x64"))
        && parts.next().is_none()
}

/// Drops Paragma's handlers, then the groups and events left empty by that.
fn take_out(hooks: &mut Map<String, Value>) {
    for list in hooks.values_mut() {
        let Some(groups) = list.as_array_mut() else { continue };
        for g in groups.iter_mut() {
            if let Some(handlers) = g.get_mut("hooks").and_then(Value::as_array_mut) {
                handlers.retain(|h| !ours(h));
            }
        }
        groups.retain(|g| g["hooks"].as_array().is_none_or(|h| !h.is_empty()));
    }
    hooks.retain(|_, list| list.as_array().is_none_or(|a| !a.is_empty()));
}

pub(super) fn read(path: &Path) -> Result<Value> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(json!({})),
        Ok(text) => {
            let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .with_context(|| format!("{} is not valid JSON; it was left as it is", path.display()))?;
            if !v.is_object() {
                bail!("{} is not a JSON object; it was left as it is", path.display());
            }
            Ok(v)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

fn hooks_object<'a>(doc: &'a mut Value, path: &Path) -> Result<&'a mut Map<String, Value>> {
    let root = doc.as_object_mut().expect("read gives an object");
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    match hooks.as_object_mut() {
        Some(h) => Ok(h),
        None => bail!("{}: \"hooks\" is not an object; it was left as it is", path.display()),
    }
}

pub(super) fn write_if_changed(path: &Path, before: &Value, after: &Value) -> Result<Change> {
    if before == after {
        return Ok(Change::Unchanged);
    }
    let text = super::layout::apply(&std::fs::read_to_string(path).unwrap_or_default(), before, after);
    crate::project::files::write_settings(path, text.as_bytes())?;
    Ok(Change::Written)
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/agents/hooks.rs"]
mod tests;
