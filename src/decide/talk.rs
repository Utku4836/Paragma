//! Listening to the conversations: Claude Code and Codex write every
//! conversation to a file; pg reads on from where it stopped (a cursor per
//! file) and asks the model about each new message.
//!
//! The user's messages: a decision, an option ruled out, a step, a rule
//! (recorded in the user's own words), or a rule said again (three times:
//! the brief puts it first). The agent's messages: an approach that did
//! not work (kept, so the next conversation does not try it again), a
//! claim that the tests pass when the last run failed. Open steps the
//! conversation finished are ticked off.
//!
//! Only conversations on this project are read: those that called pg for
//! it, and those in its linked code folders.

use super::{Outcome, Tend, questions as q};
use crate::index::Index;
use crate::note::Kind;
use crate::output::{now, one_line};
use crate::project::{Project, plan};
use crate::state::State;
use anyhow::Result;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// A message of a conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub user: bool,
    pub text: String,
}

/// Most bytes read from one file in one go.
const READ: u64 = 512 * 1024;
/// A file seen for the first time is read from this far before its end.
const FIRST: u64 = 48 * 1024;
/// Messages sent to the model at once, and the earlier ones given as context.
const CHUNK: usize = 24;
const CONTEXT: usize = 6;
/// Each message's length at most.
const LONG: usize = 1500;
/// Rule said again this many times: first in the brief.
pub const AGAIN: usize = 3;

pub fn listen(t: &Tend) -> Result<()> {
    for (conv, path) in files(t.home, t.project, &t.state) {
        listen_to(t, &conv, &path)?;
    }
    Ok(())
}

/// The conversation files on this project: (conversation key, file).
fn files(home: &crate::project::Home, project: &Project, state: &State) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let since = now() - 3 * 86_400;
    let mut ids: Vec<String> = state.journal(since).unwrap_or_default().into_iter().map(|e| e.conversation).collect();
    ids.sort();
    ids.dedup();
    let folders: Vec<String> = crate::state::links::Links::load(home)
        .folders_of(&project.name)
        .into_iter()
        .map(|f| key(Path::new(&f)))
        .collect();
    for (conv, path, cwd) in claude_files(since).into_iter().chain(codex_files(since)) {
        let mine = ids.contains(&conv) || folders.iter().any(|f| key(&cwd).starts_with(f.as_str()));
        if mine && !out.iter().any(|(_, p)| *p == path) {
            out.push((conv, path));
        }
    }
    out
}

fn key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string() + "/";
    if cfg!(windows) { s.to_lowercase() } else { s }
}

fn agent_home(var: &str, dir: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => std::env::home_dir().unwrap_or_default().join(dir),
    }
}

fn modified(p: &Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// The first `cwd` in a file's first lines.
fn cwd_of(p: &Path) -> PathBuf {
    let Ok(f) = std::fs::File::open(p) else { return PathBuf::new() };
    let mut head = Vec::new();
    let _ = f.take(64 * 1024).read_to_end(&mut head);
    for l in String::from_utf8_lossy(&head).lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        for c in [&v["cwd"], &v["payload"]["cwd"]] {
            if let Some(s) = c.as_str().filter(|s| !s.is_empty()) {
                return PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(s));
            }
        }
    }
    PathBuf::new()
}

/// Claude Code: `~/.claude/projects/<folder>/<session>.jsonl`
/// (`$CLAUDE_CONFIG_DIR` when set).
fn claude_files(since: i64) -> Vec<(String, PathBuf, PathBuf)> {
    let root = agent_home("CLAUDE_CONFIG_DIR", ".claude").join("projects");
    let mut out = Vec::new();
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            let p = f.path();
            if p.extension().is_none_or(|e| e != "jsonl") || modified(&p) < since {
                continue;
            }
            let id = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            out.push((crate::state::conversation::of_agent("claude", &id), cwd_of(&p), p));
        }
    }
    out.into_iter().map(|(c, cwd, p)| (c, p, cwd)).collect()
}

/// Codex: `~/.codex/sessions/<y>/<m>/<d>/rollout-...-<id>.jsonl`.
fn codex_files(since: i64) -> Vec<(String, PathBuf, PathBuf)> {
    let root = agent_home("CODEX_HOME", ".codex").join("sessions");
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if modified(&p) >= since - 86_400 {
                    stack.push(p);
                }
            } else if p.extension().is_some_and(|x| x == "jsonl") && modified(&p) >= since {
                let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                // rollout-2026-12-02T10-00-00-<uuid>: the id is the last 5 dashed parts
                let parts: Vec<&str> = stem.split('-').collect();
                let id = if parts.len() >= 5 { parts[parts.len() - 5..].join("-") } else { stem.clone() };
                out.push((crate::state::conversation::of_agent("codex", &id), p.clone(), cwd_of(&p)));
            }
        }
    }
    out
}

/// The messages in a stretch of a conversation file (Claude Code's or
/// Codex's lines): what the user typed, what the agent said. Tool calls,
/// their results and pg's own notes are left out.
pub fn messages(text: &str) -> Vec<Message> {
    let mut out = Vec::new();
    for l in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        // Claude Code
        if let Some(kind @ ("user" | "assistant")) = v["type"].as_str() {
            if v["isMeta"] == true || v["isSidechain"] == true {
                continue;
            }
            let c = &v["message"]["content"];
            let text = match c.as_str() {
                Some(s) => s.to_string(),
                None => c
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter(|p| p["type"] == "text")
                            .filter_map(|p| p["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default(),
            };
            push(&mut out, kind == "user", &text);
            continue;
        }
        // Codex
        let p = &v["payload"];
        if v["type"] == "response_item" && p["type"] == "message" {
            let user = p["role"] == "user";
            if !user && p["role"] != "assistant" {
                continue;
            }
            let text = p["content"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("\n"))
                .unwrap_or_default();
            push(&mut out, user, &text);
        }
    }
    out
}

fn push(out: &mut Vec<Message>, user: bool, raw: &str) {
    let text = strip_tags(raw);
    let t = text.trim();
    // what an app puts in the user's turn: commands, reminders, summaries,
    // and its one-line marks in brackets ("[Request interrupted by user]")
    let mark = !t.contains('\n') && t.starts_with('[') && t.ends_with(']');
    if t.is_empty()
        || (user
            && (mark
                || t.starts_with('<')
                || t.starts_with("This session is being continued")
                || t.starts_with("Caveat:")))
    {
        return;
    }
    let t: String = t.chars().take(LONG).collect();
    out.push(Message { user, text: t });
}

/// The text without tagged blocks an app adds (<system-reminder>...).
fn strip_tags(s: &str) -> String {
    let mut out = s.to_string();
    for tag in ["system-reminder", "local-command-stdout", "command-message", "command-name", "command-args"] {
        let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
        while let Some(a) = out.find(&open) {
            let Some(b) = out[a..].find(&close) else { break };
            out.replace_range(a..a + b + close.len(), "");
        }
    }
    out
}

/// What is new in one file since the cursor.
fn listen_to(t: &Tend, conv: &str, path: &Path) -> Result<()> {
    let cursor_key = format!("decide:talk:{}", path.to_string_lossy());
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let from = match t.state.get(&cursor_key).and_then(|v| v.parse::<u64>().ok()) {
        Some(c) if c <= len => c,
        Some(_) => 0, // the file was replaced
        None => len.saturating_sub(FIRST),
    };
    if from >= len {
        return Ok(());
    }
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(from))?;
    let mut buf = Vec::new();
    f.take(READ).read_to_end(&mut buf)?;
    // only whole lines; a first read from inside the file starts after its
    // first line break
    let start = if t.state.get(&cursor_key).is_none() && from > 0 {
        buf.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1)
    } else {
        0
    };
    let Some(end) = buf.iter().rposition(|b| *b == b'\n').map(|i| i + 1) else { return Ok(()) };
    if end <= start {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&buf[start..end]).to_string();
    let new = messages(&text);
    let ctx_key = format!("decide:talkctx:{}", path.to_string_lossy());
    let mut context: Vec<Message> = t
        .state
        .get(&ctx_key)
        .and_then(|v| serde_json::from_str::<Vec<(bool, String)>>(&v).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|(user, text)| Message { user, text })
        .collect();
    for chunk in new.chunks(CHUNK) {
        if !hear(t, conv, &context, chunk)? {
            return Ok(()); // the model did not answer: the cursor stays, read again later
        }
        context.extend(chunk.iter().cloned());
        let keep = context.len().saturating_sub(CONTEXT);
        context.drain(..keep);
    }
    let saved: Vec<(bool, String)> = context.iter().map(|m| (m.user, m.text.clone())).collect();
    t.state.set(&ctx_key, &serde_json::to_string(&saved)?)?;
    t.state.set(&cursor_key, &(from + end as u64).to_string())?;
    Ok(())
}

/// The questions about one chunk of new messages, and what comes of them.
fn hear(t: &Tend, conv: &str, context: &[Message], new: &[Message]) -> Result<bool> {
    if new.is_empty() {
        return Ok(true);
    }
    let index = Index::open(t.project)?;
    let first = context.len() + 1;
    let mut input = String::from("A conversation between a user and a coding agent about a software project.\n\n");
    for (i, m) in context.iter().chain(new).enumerate() {
        let who = if m.user { "user" } else { "agent" };
        let earlier = if i + 1 < first { " (earlier)" } else { "" };
        input.push_str(&format!("[m{} {who}{earlier}] {}\n\n", i + 1, m.text));
    }
    let mut qs = Vec::new();
    let mut rules_asked: Vec<(String, usize, String)> = Vec::new(); // (key, message, rule id)
    let failing = last_run_failed(&t.state, conv);
    for (i, m) in new.iter().enumerate() {
        let n = first + i;
        if m.user {
            qs.push(q::message_kind(&format!("k{n}"), n));
            for (piece, sim) in crate::record::near(&index, Kind::Rule, &m.text, 2)? {
                if sim >= 0.3 {
                    let k = format!("r{n}_{}", piece.id);
                    qs.push(q::repeats_rule(&k, n, &crate::record::plain(Kind::Rule, &piece.text)));
                    rules_asked.push((k, n, piece.id));
                }
            }
        } else if m.text.chars().count() >= 20 {
            qs.push(q::tried_failed(&format!("t{n}"), n));
            if failing.is_some() {
                qs.push(q::claims_pass(&format!("c{n}"), n));
            }
        }
    }
    // the open steps, when the agent worked in this stretch
    let steps: Vec<String> = if new.iter().any(|m| !m.user) {
        let note = crate::note::Note::parse(
            &crate::project::files::read_text(&t.project.note_file(plan::FILE)).unwrap_or_default(),
        );
        plan::steps(&note).into_iter().filter(|s| s.open()).rev().take(15).map(|s| s.text).collect()
    } else {
        Vec::new()
    };
    for (j, s) in steps.iter().enumerate() {
        qs.push(q::step_done(&format!("s{j}"), s));
    }
    if qs.is_empty() {
        return Ok(true);
    }
    let Ok(a) = t.ask(&input, &qs) else { return Ok(false) };
    let all: Vec<&Message> = context.iter().chain(new).collect();
    for (i, m) in new.iter().enumerate() {
        let n = first + i;
        if m.user && t.may("listen", "conversations") {
            if let Some((kind, sure)) =
                a.get(&format!("k{n}")).and_then(|x| x.choice().map(|(b, s)| (b.to_string(), s)))
            {
                record(t, conv, &index, &kind, sure, m, all.get(n.wrapping_sub(2)).copied())?;
            }
        } else if !m.user {
            if let Some(x) = a.get(&format!("t{n}"))
                && x.yes() >= t.settings.act
            {
                let rel = super::jobs::free_in(t.project, "tried", &m.text);
                let text = format!(
                    "{}\n\n(an approach that did not work, said by the agent in a conversation on {})",
                    m.text,
                    crate::output::date(now())
                );
                let action = json!({"op": "record_note", "rel": rel, "text": text});
                t.decide("listen", "tried_failed", x.yes(), "yes", &action, conv);
            }
            if let (Some(x), Some(run)) = (a.get(&format!("c{n}")), failing.as_ref())
                && x.yes() >= t.settings.act
            {
                t.note("listen", "claims_pass", x.yes(), "yes", conv, "said");
                let _ = crate::cli::look::say_later(
                    &t.state,
                    conv,
                    &format!(
                        "you said the tests pass, but the last pg run failed ({run}): run it again (pg run -- ...) before saying so"
                    ),
                );
            }
        }
    }
    for (k, n, id) in rules_asked {
        if a.get(&k).is_some_and(|x| x.yes() >= t.settings.act) {
            said_again(t, &id, &format!("{conv}#{n}#{}", one_line(&all[n - 1].text, 40)))?;
        }
    }
    for (j, s) in steps.iter().enumerate() {
        if let Some(x) = a.get(&format!("s{j}"))
            && x.yes() >= t.settings.ask
        {
            t.decide("listen", "step_done", x.yes(), "yes", &json!({"op": "close_step", "text": s}), conv);
        }
    }
    Ok(true)
}

/// A user's message of a kind worth keeping: recorded in their words, when
/// memory does not hold it yet.
fn record(
    t: &Tend,
    conv: &str,
    index: &Index,
    kind: &str,
    sure: f64,
    m: &Message,
    before: Option<&Message>,
) -> Result<()> {
    let (k, action) = match kind {
        "decision" => (Kind::Decision, json!({"op": "record_decision", "text": m.text})),
        "rejected" => {
            let proposed =
                before.filter(|b| !b.user).map(|b| format!("Proposed by the agent before: {}", one_line(&b.text, 300)));
            (
                Kind::Decision,
                json!({"op": "record_decision", "text": m.text, "rejected": true, "alternatives": proposed}),
            )
        }
        "rule" => (Kind::Rule, json!({"op": "record_rule", "text": m.text})),
        "step" => (Kind::Note, json!({"op": "record_step", "text": one_line(&m.text, 300)})),
        _ => return Ok(()),
    };
    // already in memory in other words
    if k != Kind::Note
        && let Some((piece, sim)) = crate::record::near(index, k, &m.text, 1)?.into_iter().next()
        && sim >= 0.8
    {
        t.note("listen", "message_kind", sure, kind, &piece.id, "known");
        return Ok(());
    }
    let outcome = t.decide("listen", "message_kind", sure, kind, &action, conv);
    if outcome == Outcome::Done {
        let _ = crate::cli::look::say_later(
            &t.state,
            conv,
            &format!("pg {} from the user's words (pg undo takes it back)", super::act::describe(&action)),
        );
    }
    Ok(())
}

/// One more time the user said a rule again; the third time, flagged.
fn said_again(t: &Tend, rule: &str, at: &str) -> Result<()> {
    let key = format!("decide:again:{rule}");
    let mut times: Vec<String> = t.state.get(&key).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    if times.iter().any(|x| x == at) {
        return Ok(());
    }
    times.push(at.to_string());
    t.state.set(&key, &serde_json::to_string(&times)?)?;
    t.note("listen", "repeats_rule", 1.0, "yes", rule, "counted");
    if times.len() >= AGAIN {
        let mut flagged: Vec<String> =
            t.state.get("decide:flagged").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
        if !flagged.iter().any(|r| r == rule) {
            flagged.push(rule.to_string());
            t.state.set("decide:flagged", &serde_json::to_string(&flagged)?)?;
        }
    }
    Ok(())
}

/// The rules the user had to say again and again, for the top of the brief.
pub fn flagged_rules(project: &Project, state: &State) -> Vec<String> {
    let flagged: Vec<String> =
        state.get("decide:flagged").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    if flagged.is_empty() {
        return Vec::new();
    }
    let rules = crate::project::files::read_text(&project.note_file(crate::record::RULES_FILE)).unwrap_or_default();
    let note = crate::note::Note::parse(&rules);
    note.body
        .lines()
        .filter_map(crate::note::rule_line)
        .filter(|(id, _)| flagged.iter().any(|f| f == id))
        .map(|(id, text)| {
            let n = state
                .get(&format!("decide:again:{id}"))
                .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
                .map_or(0, |v| v.len());
            format!("the user had to say {id} again ({n} times): follow it every time: {}", one_line(text, 120))
        })
        .collect()
}

/// The conversation's last run, when it failed: "cargo test, 2 failing".
fn last_run_failed(state: &State, conv: &str) -> Option<String> {
    let runs = state.journal(now() - 6 * 3600).ok()?;
    runs.into_iter()
        .rev()
        .filter(|e| e.conversation == conv)
        .find_map(|e| match e.did {
            crate::state::journal::Did::Run { command, passed, failing } => Some((command, passed, failing)),
            _ => None,
        })
        .filter(|(_, passed, _)| !passed)
        .map(|(c, _, f)| format!("{}, {f} failing", one_line(&c, 40)))
}
