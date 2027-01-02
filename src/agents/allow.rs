//! What an agent may do with pg without asking each time, written into its
//! own settings only when the user says so (`pg setup <agent> --allow`), and
//! taken out again entry by entry:
//!
//! - Claude Code: pg's commands that look, note and plan. What runs commands,
//!   removes, syncs or sets up is never among them, and a write that takes a
//!   file in or keeps a key still asks.
//! - Codex: its sandbox may write to pg's memory, and to nothing else more.
//!
//! OpenCode runs commands without asking as it comes, and for Antigravity no
//! such setting is known.

use super::hooks::Change;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The agents this can be set for.
pub const AGENTS: [&str; 2] = ["claude", "codex"];

const ALLOW: [&str; 7] = ["open", "find", "read", "ls", "steps", "write", "finish"];
/// ("ask" goes before "allow")
const ASK: [&str; 3] = ["Bash(pg write *--file*)", "Bash(pg write *--attach*)", "Bash(pg write *--secret*)"];

/// The settings file of one of `AGENTS`.
pub fn file(agent: &str) -> PathBuf {
    match agent {
        "codex" => super::codex_home().join("config.toml"),
        _ => super::hooks::file(agent, None),
    }
}

/// What it comes to, said before and after.
pub fn says(agent: &str, memory: &Path) -> String {
    match agent {
        "codex" => format!("the sandbox may also write to {}", super::short(memory)),
        _ => format!(
            "pg {} run without asking; a write with --file or --secret, and every other pg command, still ask",
            ALLOW.join(", ")
        ),
    }
}

pub fn set(agent: &str, path: &Path, memory: &Path) -> Result<Change> {
    match agent {
        "codex" => change_text(path, |t| add_root(t, memory)),
        _ => change_rules(path, true),
    }
}

pub fn remove(agent: &str, path: &Path, memory: &Path) -> Result<Change> {
    match agent {
        _ if !path.is_file() => Ok(Change::Unchanged),
        "codex" => change_text(path, |t| Ok(drop_root(t, memory))),
        _ => change_rules(path, false),
    }
}

pub fn is_set(agent: &str, path: &Path, memory: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    match agent {
        "codex" => root_line(&text, memory).is_some(),
        _ => serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).is_ok_and(|v| {
            let have = v["permissions"]["allow"].as_array();
            have.is_some_and(|all| allow_rules().iter().any(|r| all.contains(&json!(r))))
        }),
    }
}

fn allow_rules() -> Vec<String> {
    ALLOW.iter().map(|c| format!("Bash(pg {c} *)")).chain(["Bash(pg open)".into(), "Bash(pg steps)".into()]).collect()
}

fn change_rules(path: &Path, on: bool) -> Result<Change> {
    let before = super::hooks::read(path)?;
    let mut doc = before.clone();
    let all = [("allow", allow_rules()), ("ask", ASK.iter().map(|r| r.to_string()).collect())];
    for (list, rules) in all {
        if !doc["permissions"].is_null() && !doc["permissions"].is_object() {
            bail!("{}: permissions is not an object; it was left as it is", path.display());
        }
        if doc["permissions"][list].is_null() {
            if !on {
                continue;
            }
            doc["permissions"][list] = json!([]);
        }
        let Some(have) = doc["permissions"][list].as_array_mut() else {
            bail!("{}: permissions.{list} is not a list; it was left as it is", path.display());
        };
        if on {
            let new: Vec<Value> = rules.iter().map(|r| json!(r)).filter(|r| !have.contains(r)).collect();
            have.extend(new);
        } else {
            have.retain(|r| !rules.iter().any(|ours| r == ours));
            if have.is_empty()
                && let Some(p) = doc["permissions"].as_object_mut()
            {
                p.remove(list);
            }
        }
    }
    if doc["permissions"].as_object().is_some_and(|p| p.is_empty())
        && let Some(o) = doc.as_object_mut()
    {
        o.remove("permissions");
    }
    super::hooks::write_if_changed(path, &before, &doc)
}

fn change_text(path: &Path, change: impl Fn(&str) -> Result<String>) -> Result<Change> {
    let before = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let after = change(&before)?;
    if after == before {
        return Ok(Change::Unchanged);
    }
    crate::project::files::write_settings(path, after.as_bytes())?;
    Ok(Change::Written)
}

const TABLE: &str = "sandbox_workspace_write";
const ROOTS: &str = "writable_roots";

/// The folder as a TOML string.
fn root(memory: &Path) -> String {
    format!("\"{}\"", memory.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""))
}

/// A line without what stands after a # outside of quotes.
fn bare(line: &str) -> &str {
    let mut quote = None;
    for (i, c) in line.char_indices() {
        match (quote, c) {
            (None, '#') => return line[..i].trim(),
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if q == c => quote = None,
            _ => {}
        }
    }
    line.trim()
}

/// The lines of the table: its head and the line after its last.
fn table(lines: &[&str]) -> Option<(usize, usize)> {
    let head = lines.iter().position(|l| bare(l) == format!("[{TABLE}]"))?;
    let end = lines.iter().skip(head + 1).position(|l| {
        let l = bare(l);
        // (a list goes on with "[" only inside brackets, which this never writes)
        l.starts_with('[') && l.ends_with(']') && !l.contains(',') && !l.contains('"')
            || l.starts_with("[") && l.contains(".\"")
    });
    Some((head, end.map_or(lines.len(), |n| head + 1 + n)))
}

fn is_roots(line: &str) -> bool {
    bare(line).split_once('=').is_some_and(|(k, _)| k.trim() == ROOTS)
}

/// The line that names the folder in the table's list.
fn root_line(text: &str, memory: &Path) -> Option<usize> {
    let lines: Vec<&str> = text.lines().collect();
    let (head, end) = table(&lines)?;
    let list = (head..end).find(|i| is_roots(lines[*i]))?;
    (list..end)
        .take_while(|i| *i == list || !bare(lines[*i - 1]).ends_with(']'))
        .find(|i| bare(lines[*i]).contains(&root(memory)))
}

fn add_root(text: &str, memory: &Path) -> Result<String> {
    if root_line(text, memory).is_some() {
        return Ok(text.to_string());
    }
    let lines: Vec<&str> = text.lines().collect();
    let by_hand = |why: &str| {
        anyhow::anyhow!(
            "the Codex settings were left as they are: {why}. By hand: let it also write to {}",
            root(memory)
        )
    };
    if lines.iter().any(|l| bare(l).split_once('=').is_some_and(|(k, _)| k.trim() == "default_permissions")) {
        return Err(by_hand("they use a permissions profile, which does not go together with sandbox folders"));
    }
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    match table(&lines) {
        Some((head, last)) => match (head + 1..last).find(|i| is_roots(lines[*i])) {
            Some(i) => {
                let Some((before, after)) = lines[i].split_once('[') else {
                    return Err(by_hand("their list of folders is written in a way pg does not change"));
                };
                let sep = if after.trim_start().starts_with(']') { "" } else { ", " };
                out[i] = format!("{before}[{}{sep}{}", root(memory), after.trim_start());
            }
            None => out.insert(head + 1, format!("{ROOTS} = [{}]", root(memory))),
        },
        None if lines.iter().any(|l| bare(l).starts_with(TABLE)) => {
            return Err(by_hand("their sandbox settings are written in a way pg does not change"));
        }
        None => {
            while out.last().is_some_and(|l| l.trim().is_empty()) {
                out.pop();
            }
            if !out.is_empty() {
                out.push(String::new());
            }
            out.extend([format!("[{TABLE}]"), format!("{ROOTS} = [{}]", root(memory))]);
        }
    }
    Ok(out.join(end) + end)
}

fn drop_root(text: &str, memory: &Path) -> String {
    let Some(i) = root_line(text, memory) else { return text.to_string() };
    let lines: Vec<&str> = text.lines().collect();
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let ours = root(memory);
    let mut line = lines[i].to_string();
    for with in [format!("{ours}, "), format!("{ours},"), format!(", {ours}"), ours] {
        if line.contains(&with) {
            line = line.replacen(&with, "", 1);
            break;
        }
    }
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    let empty = is_roots(&line) && line.split_once('=').is_some_and(|(_, v)| v.trim() == "[]");
    if empty || line.trim().is_empty() {
        out.remove(i);
    } else {
        out[i] = line;
    }
    // a table with nothing left in it goes, and the empty line above it
    let now: Vec<&str> = out.iter().map(String::as_str).collect();
    if let Some((head, last)) = table(&now)
        && now[head + 1..last].iter().all(|l| l.trim().is_empty())
    {
        let from = if head > 0 && now[head - 1].trim().is_empty() { head - 1 } else { head };
        out.drain(from..if last == now.len() { last } else { head + 1 });
    }
    if out.is_empty() { String::new() } else { out.join(end) + end }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/agents/allow.rs"]
mod tests;
