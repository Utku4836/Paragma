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
//! Only conversations on this project are read: those in its linked code
//! folders, and those that called pg for it (elsewhere: each message of the
//! user is first asked to be about this project). A long message is judged
//! sentence by sentence, and only the sentence that is a decision or a rule
//! is kept, in the user's words; a request done at once is not a step.

use super::gate::{Proposal, names};
use super::{Tend, questions as q};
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
    for (conv, path, visiting) in files(t.home, t.project, &t.state) {
        listen_to(t, &conv, &path, visiting)?;
    }
    Ok(())
}

/// The conversation files on this project: (conversation key, file, whether
/// it only called pg for it from elsewhere).
fn files(home: &crate::project::Home, project: &Project, state: &State) -> Vec<(String, PathBuf, bool)> {
    let mut out: Vec<(String, PathBuf, bool)> = Vec::new();
    let since = now() - 3 * 86_400;
    let mut ids: Vec<String> = state.journal(since).unwrap_or_default().into_iter().map(|e| e.conversation).collect();
    ids.sort();
    ids.dedup();
    let folders: Vec<String> = crate::state::links::Links::load(home)
        .folders_of(&project.name)
        .into_iter()
        .map(|f| key(Path::new(&f)))
        .collect();
    // conversations whose hooks told pg their file: tied to this project for sure
    for (conv, path, at) in hooked_list(state) {
        let path = PathBuf::from(path);
        if at >= since && path.is_file() && !out.iter().any(|(_, p, _)| *p == path) && cwd_of(&path).is_some() {
            out.push((conv, path, false));
        }
    }
    for (conv, path, cwd) in claude_files(since).into_iter().chain(codex_files(since)) {
        let cwd = key(&cwd);
        let here = folders.iter().any(|f| cwd.starts_with(f.as_str()));
        if (here || ids.binary_search(&conv).is_ok()) && !out.iter().any(|(_, p, _)| *p == path) {
            out.push((conv, path, !here));
        }
    }
    out
}

const HOOKED: &str = "decide:hooked";

/// The conversations the hooks told of: (conversation, file, when).
fn hooked_list(state: &State) -> Vec<(String, String, i64)> {
    state.get(HOOKED).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// A hook of this conversation fired (UserPromptSubmit, Stop): its file is
/// kept, so the listener reads it as this project's; the user's own words
/// are kept too (what the app puts in the user's turn is not theirs).
pub fn hooked(project: &Project, conversation: &str, transcript: &str, prompt: Option<&str>) {
    if conversation.is_empty()
        || super::settings::Settings::load(&crate::project::Home::locate()).mode == super::settings::Mode::Off
    {
        return;
    }
    let Ok(state) = State::open(project) else { return };
    if !transcript.is_empty() {
        let mut list = hooked_list(&state);
        list.retain(|(c, _, _)| c != conversation);
        list.push((conversation.to_string(), transcript.to_string(), now()));
        let keep = list.len().saturating_sub(30);
        list.drain(..keep);
        let _ = state.set(HOOKED, &serde_json::to_string(&list).unwrap_or_default());
    }
    if let Some(p) = prompt.map(str::trim).filter(|p| !p.is_empty()) {
        let key = format!("decide:prompts:{conversation}");
        let mut said: Vec<String> = state.get(&key).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
        said.push(start_of(p));
        let keep = said.len().saturating_sub(40);
        said.drain(..keep);
        let _ = state.set(&key, &serde_json::to_string(&said).unwrap_or_default());
    }
}

/// The start of a text, to know it again: tags out, spaces folded, lower case.
fn start_of(text: &str) -> String {
    strip_tags(text).split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().chars().take(60).collect()
}

/// The user's words the hooks saw in a conversation, when they were watching it.
fn prompts_of(state: &State, conversation: &str) -> Option<Vec<String>> {
    state
        .get(&format!("decide:prompts:{conversation}"))
        .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
        .filter(|v| !v.is_empty())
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

/// None excludes automated sessions, even if a hook or journal linked them.
/// Their user turns may contain copied instructions and earlier tool output.
fn cwd_of(p: &Path) -> Option<PathBuf> {
    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(std::fs::File::open(p).ok()?.take(READ));
    let mut line = Vec::new();
    let mut read = 0;
    while read < 64 * 1024 {
        line.clear();
        let n = reader.read_until(b'\n', &mut line).ok()?;
        if n == 0 {
            break;
        }
        read += n;
        if read as u64 == READ && !line.ends_with(b"\n") {
            return None;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
        if v["type"] == "session_meta" {
            let source = &v["payload"]["source"];
            if source.get("subagent").is_some() || source == "subagent" {
                return None;
            }
        }
        for c in [&v["cwd"], &v["payload"]["cwd"]] {
            if let Some(s) = c.as_str().filter(|s| !s.is_empty()) {
                return Some(PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(s)));
            }
        }
    }
    Some(PathBuf::new())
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
            if let Some(cwd) = cwd_of(&p) {
                out.push((crate::state::conversation::of_agent("claude", &id), p, cwd));
            }
        }
    }
    out
}

/// Codex: `~/.codex/sessions/<y>/<m>/<d>/rollout-...-<id>.jsonl`.
fn codex_files(since: i64) -> Vec<(String, PathBuf, PathBuf)> {
    let root = agent_home("CODEX_HOME", ".codex").join("sessions");
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            // Appending to an old session does not change any ancestor's
            // timestamp. Follow real directories only, never symlink cycles.
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                stack.push(e.path());
            } else if kind.is_file()
                && Path::new(&e.file_name()).extension().is_some_and(|x| x == "jsonl")
                && e.metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .is_some_and(|t| t.as_secs() as i64 >= since)
            {
                let p = e.path();
                let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                // rollout-2026-12-02T10-00-00-<uuid>: the id is the last 5 dashed parts
                let parts: Vec<&str> = stem.split('-').collect();
                let id = if parts.len() >= 5 { parts[parts.len() - 5..].join("-") } else { stem.clone() };
                if let Some(cwd) = cwd_of(&p) {
                    out.push((crate::state::conversation::of_agent("codex", &id), p, cwd));
                }
            }
        }
    }
    out
}

/// The messages in a stretch of a conversation file (Claude Code's or
/// Codex's lines): what the user typed, what the agent said. Tool calls,
/// their results and pg's own notes are left out.
/// The messages with where each one's line ends in the text (bytes): the
/// cursor moves on after each part read.
fn messages_at(text: &str) -> Vec<(Message, usize)> {
    let mut out: Vec<(Message, usize)> = Vec::new();
    let mut at = 0;
    for raw in text.split_inclusive('\n') {
        at += raw.len();
        let mut found = Vec::new();
        line_messages(raw.trim_end(), &mut found);
        out.extend(found.into_iter().map(|m| (m, at)));
    }
    out
}

fn line_messages(l: &str, out: &mut Vec<Message>) {
    let Ok(v) = serde_json::from_str::<Value>(l) else { return };
    // Claude Code
    if let Some(kind @ ("user" | "assistant")) = v["type"].as_str() {
        if v["isMeta"] == true || v["isSidechain"] == true {
            return;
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
        push(out, kind == "user", &text);
        return;
    }
    // Codex
    let p = &v["payload"];
    if v["type"] == "response_item" && p["type"] == "message" {
        let user = p["role"] == "user";
        if !user && p["role"] != "assistant" {
            return;
        }
        let text = p["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x["text"].as_str())
            .map(|s| if user { codex_user_text(s) } else { s })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        push(out, user, &text);
    }
}

/// Codex may prepend project instructions and environment metadata to a
/// user turn. Strip only complete leading envelopes, before truncation.
fn codex_user_text(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let end = if text.starts_with("# AGENTS.md instructions") && text.contains("<INSTRUCTIONS>") {
            "</INSTRUCTIONS>"
        } else if text.starts_with("<environment_context>") {
            "</environment_context>"
        } else {
            return text;
        };
        let Some((_, rest)) = text.split_once(end) else { return "" };
        text = rest;
    }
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

/// The text without tagged blocks an app adds (<system-reminder>...), and
/// without text pasted into it (<pasted_content id="...">): someone else's
/// words, not the user's.
fn strip_tags(s: &str) -> String {
    let mut out = s.to_string();
    for tag in
        ["system-reminder", "local-command-stdout", "command-message", "command-name", "command-args", "pasted_content"]
    {
        let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
        let mut from = 0;
        while let Some(i) = out[from..].find(&open) {
            let a = from + i;
            // the tag itself, not a longer name: <tag> or <tag attr="...">
            if !out[a + open.len()..].starts_with(|c: char| c == '>' || c.is_whitespace()) {
                from = a + open.len();
                continue;
            }
            let Some(b) = out[a..].find(&close) else { break };
            out.replace_range(a..a + b + close.len(), "");
            from = a;
        }
    }
    out
}

/// Where the next line starts after a byte (past a line too long to read).
fn next_line(path: &Path, from: u64) -> Option<u64> {
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut at = from;
    let mut block = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut block).ok()?;
        if n == 0 {
            return None;
        }
        if let Some(i) = block[..n].iter().position(|b| *b == b'\n') {
            return Some(at + i as u64 + 1);
        }
        at += n as u64;
    }
}

/// A long message of the user, cut into its sentences (at . ! ? and line
/// breaks); short pieces stay with the one before.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        cur.push(*c);
        let end = matches!(c, '.' | '!' | '?') && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if end || *c == '\n' {
            let s = cur.trim().to_string();
            if s.split_whitespace().count() < 3 && !out.is_empty() {
                let last = out.last_mut().expect("not empty");
                last.push(' ');
                last.push_str(&s);
            } else if !s.is_empty() {
                out.push(s);
            }
            cur.clear();
        }
    }
    let s = cur.trim().to_string();
    if !s.is_empty() {
        if s.split_whitespace().count() < 3 && !out.is_empty() {
            let last = out.last_mut().expect("not empty");
            last.push(' ');
            last.push_str(&s);
        } else {
            out.push(s);
        }
    }
    // long ones with few full stops (how many write): cut at their joints too
    let mut parts: Vec<String> = out.iter().flat_map(|s| clauses(s)).collect();
    parts.truncate(SENTENCES);
    parts
}

/// Words that join two thoughts: a long sentence is cut before them.
const JOINERS: &[&str] =
    &["birde", "ayrıca", "sonrasında", "ama", "fakat", "ancak", "also", "but", "however", "besides", "plus"];

/// A long sentence cut at its joints: after a comma, before a joining word
/// ("birde", "also", "but"), never inside quotes or code, each part at least
/// three words. A short one stays whole.
pub fn clauses(sentence: &str) -> Vec<String> {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    if words.len() <= 12 {
        return vec![sentence.to_string()];
    }
    let mut out: Vec<String> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut quoted = false;
    for (i, w) in words.iter().enumerate() {
        let bare = w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        let rest = words.len() - i;
        let joiner =
            JOINERS.contains(&bare.as_str()) || (bare == "bir" && words.get(i + 1).is_some_and(|n| *n == "de"));
        if !quoted && joiner && cur.len() >= 3 && rest >= 3 {
            out.push(cur.join(" "));
            cur.clear();
        }
        cur.push(w);
        quoted ^= (w.matches('"').count() + w.matches('`').count()) % 2 == 1;
        if !quoted && w.ends_with(',') && cur.len() >= 4 && rest > 3 {
            out.push(cur.join(" ").trim_end_matches(',').to_string());
            cur.clear();
        }
    }
    if !cur.is_empty() {
        if cur.len() < 3 && !out.is_empty() {
            let last = out.last_mut().expect("not empty");
            last.push(' ');
            last.push_str(&cur.join(" "));
        } else {
            out.push(cur.join(" "));
        }
    }
    out
}

/// Most sentences of one message judged on their own.
const SENTENCES: usize = 12;
/// Most questions in one request about a conversation.
const QUESTIONS: usize = 60;

/// What is new in one file since the cursor; the cursor moves on after
/// each part the model answered.
fn listen_to(t: &Tend, conv: &str, path: &Path, visiting: bool) -> Result<()> {
    let cursor_key = format!("decide:talk:{}", path.to_string_lossy());
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let cursor = t.state.get(&cursor_key).and_then(|v| v.parse::<u64>().ok());
    let from = match cursor {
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
    let full = buf.len() as u64 >= READ;
    // a first read from inside the file starts after its first line break
    let start = if cursor.is_none() && from > 0 {
        match buf.iter().position(|b| *b == b'\n') {
            Some(i) => i + 1,
            None if full => {
                // inside one long line: on after it
                if let Some(n) = next_line(path, from + buf.len() as u64) {
                    t.state.set(&cursor_key, &n.to_string())?;
                }
                return Ok(());
            }
            None => return Ok(()),
        }
    } else {
        0
    };
    let end = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    if end <= start {
        // no whole line: a line longer than a read (a picture, a large tool
        // output) is passed over; a line still being written waits
        if full && let Some(n) = next_line(path, from + buf.len() as u64) {
            t.state.set(&cursor_key, &n.to_string())?;
        } else if cursor.is_none() {
            t.state.set(&cursor_key, &(from + start as u64).to_string())?;
        }
        return Ok(());
    }
    let text = String::from_utf8_lossy(&buf[start..end]).to_string();
    let mut all = messages_at(&text);
    // a conversation the hooks watch: a "user" message they did not see is
    // the app's (a summary, a notice, a reminder), not the user's words
    if let Some(said) = prompts_of(&t.state, conv) {
        all.retain(|(m, _)| {
            if !m.user {
                return true;
            }
            let mine = start_of(&m.text);
            said.iter().any(|p| !p.is_empty() && (mine.starts_with(p.as_str()) || p.starts_with(mine.as_str())))
        });
    }
    // the user's last words wait for the agent's turn, so what the agent
    // records in it is seen first; not once the conversation is quiet
    // (more was written after this read: they are not the last words)
    let quiet = full || modified(path) < now() - 3600;
    let (new, held) = match all.iter().rposition(|(m, _)| !m.user) {
        _ if quiet => (all, false),
        Some(k) => {
            let held = k + 1 < all.len();
            (all[..=k].to_vec(), held)
        }
        None => (Vec::new(), !all.is_empty()),
    };
    let ctx_key = format!("decide:talkctx:{}", path.to_string_lossy());
    let mut context: Vec<Message> = t
        .state
        .get(&ctx_key)
        .and_then(|v| serde_json::from_str::<Vec<(bool, String)>>(&v).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|(user, text)| Message { user, text })
        .collect();
    let about = visiting.then(|| {
        let note = crate::note::Note::parse(
            &crate::project::files::read_text(&t.project.note_file(plan::FILE)).unwrap_or_default(),
        );
        (t.project.name.clone(), one_line(&plan::goal(&note), 200))
    });
    // parts of the conversation, each within the questions' room
    let mut i = 0;
    while i < new.len() {
        let mut j = i;
        let mut room = 0;
        while j < new.len() && j - i < CHUNK {
            let m = &new[j].0;
            let n = if m.user { sentences(&m.text).len().max(1) + 3 } else { 2 };
            if j > i && room + n > QUESTIONS {
                break;
            }
            room += n;
            j += 1;
        }
        let chunk: Vec<Message> = new[i..j].iter().map(|(m, _)| m.clone()).collect();
        if !hear(t, conv, &context, &chunk, about.as_ref())? {
            return Ok(()); // the model did not answer: read again from here later
        }
        context.extend(chunk);
        let keep = context.len().saturating_sub(CONTEXT);
        context.drain(..keep);
        let saved: Vec<(bool, String)> = context.iter().map(|m| (m.user, m.text.clone())).collect();
        t.state.set(&ctx_key, &serde_json::to_string(&saved)?)?;
        t.state.set(&cursor_key, &(from + (start + new[j - 1].1) as u64).to_string())?;
        i = j;
    }
    let read_to = match new.last() {
        _ if !held => end,
        Some((_, at)) => start + at,
        None => start,
    };
    t.state.set(&cursor_key, &(from + read_to as u64).to_string())?;
    Ok(())
}

/// What a record says: a decision's Decision section, a rule's line.
fn record_text(project: &Project, index: &Index, id: &str) -> Option<String> {
    let row = index.note_by_ref(id).ok()??;
    let text = crate::project::files::read_text(&project.note_file(&row.path)).ok()?;
    if row.path == crate::record::RULES_FILE {
        return crate::note::Note::parse(&text)
            .body
            .lines()
            .filter_map(crate::note::rule_line)
            .find(|(r, _)| *r == id)
            .map(|(_, t)| t.to_string());
    }
    Some(crate::record::plain(Kind::Decision, &crate::note::Note::parse(&text).body))
}

/// Whether the agent already recorded the user's words in this
/// conversation (in any language, in other words): its records of the
/// last hours, asked of the model against the words.
fn agent_recorded(t: &Tend, conv: &str, index: &Index, kind: Kind, words: &str) -> Result<bool> {
    let since = now() - 12 * 3600;
    let mut ids: Vec<String> = Vec::new();
    for e in t.state.journal(since).unwrap_or_default() {
        if e.conversation != conv {
            continue;
        }
        if let crate::state::journal::Did::Write { kind: k, id, .. } = e.did
            && k == kind.as_str()
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    let records: Vec<(String, String)> =
        ids.into_iter().rev().take(6).filter_map(|id| record_text(t.project, index, &id).map(|x| (id, x))).collect();
    if records.is_empty() {
        return Ok(false);
    }
    let input = format!(
        "The user's words:
{words}

{}",
        records
            .iter()
            .enumerate()
            .map(|(i, (id, x))| format!("Record {} ({id}): {x}", i + 1))
            .collect::<Vec<_>>()
            .join(
                "
"
            )
    );
    let qs: Vec<_> = (1..=records.len()).map(|i| q::same_as(&format!("r{i}"), i)).collect();
    let Ok(a) = t.ask(&input, &qs) else { return Ok(false) };
    Ok((1..=records.len()).any(|i| a.get(&format!("r{i}")).is_some_and(|x| x.yes() >= t.settings.act)))
}

/// One user message's parts judged: the whole message, or its sentences.
struct Said {
    /// The question's key.
    key: String,
    /// Which message (1-based, with the context).
    n: usize,
    text: String,
    question: super::provider::Question,
}

/// The questions about one chunk of new messages, and what comes of them.
fn hear(t: &Tend, conv: &str, context: &[Message], new: &[Message], about: Option<&(String, String)>) -> Result<bool> {
    if new.is_empty() {
        return Ok(true);
    }
    let index = Index::open(t.project)?;
    let first = context.len() + 1;
    let mut input = String::from("A conversation between a user and a coding agent about a software project.\n\n");
    let mut said: Vec<Said> = Vec::new();
    for (i, m) in context.iter().chain(new).enumerate() {
        let n = i + 1;
        let who = if m.user { "user" } else { "agent" };
        let earlier = if n < first { " (earlier)" } else { "" };
        let parts = if m.user && n >= first { sentences(&m.text) } else { Vec::new() };
        if parts.len() > 1 {
            let marked: Vec<String> = parts.iter().enumerate().map(|(j, s)| format!("[m{n}.{}] {s}", j + 1)).collect();
            input.push_str(&format!("[m{n} {who}{earlier}] {}\n\n", marked.join(" ")));
            for (j, s) in parts.iter().enumerate() {
                let key = format!("k{n}_{}", j + 1);
                said.push(Said { question: q::sentence_kind(&key, n, j + 1), key, n, text: s.clone() });
            }
        } else {
            input.push_str(&format!("[m{n} {who}{earlier}] {}\n\n", m.text));
            if m.user && n >= first {
                let key = format!("k{n}");
                said.push(Said { question: q::message_kind(&key, n), key, n, text: m.text.clone() });
            }
        }
    }
    let mut qs: Vec<super::provider::Question> = said.iter().map(|s| s.question.clone()).collect();
    let mut rules_asked: Vec<(String, usize, String)> = Vec::new(); // (key, message, rule id)
    let failing = last_run_failed(&t.state, conv);
    for (i, m) in new.iter().enumerate() {
        let n = first + i;
        if m.user {
            if let Some((name, goal)) = about {
                qs.push(q::about_project(&format!("a{n}"), n, name, goal));
            }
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
    let worked: String = new.iter().filter(|m| !m.user).map(|m| m.text.as_str()).collect::<Vec<_>>().join("\n");
    let steps: Vec<String> = if worked.is_empty() {
        Vec::new()
    } else {
        let note = crate::note::Note::parse(
            &crate::project::files::read_text(&t.project.note_file(plan::FILE)).unwrap_or_default(),
        );
        // only the steps this stretch names: nothing new is said of the others
        plan::steps(&note)
            .into_iter()
            .filter(|s| s.open() && names(&s.text, &worked))
            .take(15)
            .map(|s| s.text)
            .collect()
    };
    let step_qs: Vec<_> = steps.iter().enumerate().map(|(j, s)| q::step_done(&format!("s{j}"), s)).collect();
    qs.extend(step_qs.iter().cloned());
    if qs.is_empty() {
        return Ok(true);
    }
    let Ok(a) = t.ask(&input, &qs) else { return Ok(false) };
    let all: Vec<&Message> = context.iter().chain(new).collect();
    // a message about another project: none of it is kept here
    let elsewhere = |n: usize| about.is_some() && a.get(&format!("a{n}")).is_none_or(|x| x.yes() < 0.5);
    if t.may("listen", "conversations") {
        for s in &said {
            if elsewhere(s.n) {
                continue;
            }
            if let Some((kind, sure)) = a.get(&s.key).and_then(|x| x.choice().map(|(b, p)| (b.to_string(), p))) {
                let before = all.get(s.n.wrapping_sub(2)).copied();
                record(t, conv, &index, &kind, sure, &s.text, before, &input, &s.question)?;
            }
        }
    }
    for (i, m) in new.iter().enumerate() {
        let n = first + i;
        if m.user {
            continue;
        }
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
            let tq = q::tried_failed(&format!("t{n}"), n);
            t.propose(
                Proposal::new("listen", "tried_failed", x.yes(), "yes", action).conversation(conv).on(&input, &tq),
            );
        }
        if let (Some(x), Some(run)) = (a.get(&format!("c{n}")), failing.as_ref())
            && x.yes() >= t.settings.act
        {
            t.note("listen", "claims_pass", x.yes(), "yes", conv, "said");
            let _ = crate::cli::look::say_later(
                &t.state,
                conv,
                &format!(
                    "you said the tests pass, but the last test run failed ({run}): run it again (pg run -- ...) before saying so"
                ),
            );
        }
    }
    for (k, n, id) in rules_asked {
        if !elsewhere(n) && a.get(&k).is_some_and(|x| x.yes() >= t.settings.act) {
            said_again(t, &id, &format!("{conv}#{n}#{}", one_line(&all[n - 1].text, 40)))?;
        }
    }
    for (j, s) in steps.iter().enumerate() {
        if let Some(x) = a.get(&format!("s{j}"))
            && x.yes() >= t.settings.ask
        {
            let p = Proposal::new("listen", "step_done", x.yes(), "yes", json!({"op": "close_step", "text": s}))
                .conversation(conv)
                .on(&input, &step_qs[j])
                .evidence(names(s, &worked))
                .check(&input, q::step_left("left", s), true);
            t.propose(p);
        }
    }
    Ok(true)
}

/// A user's message (or sentence) of a kind worth keeping: recorded in
/// their words, when memory does not hold it yet.
#[allow(clippy::too_many_arguments)]
fn record(
    t: &Tend,
    conv: &str,
    index: &Index,
    kind: &str,
    sure: f64,
    text: &str,
    before: Option<&Message>,
    input: &str,
    question: &super::provider::Question,
) -> Result<()> {
    let cleaned = clean_words(text);
    let text = cleaned.as_str();
    let (k, action) = match kind {
        "decision" => (Kind::Decision, json!({"op": "record_decision", "text": text})),
        "rejected" => {
            let proposed =
                // the agent's whole message: what it proposed is rarely its first line
                before.filter(|b| !b.user).map(|b| format!("Proposed by the agent before: {}", crate::output::flat(&b.text, 500)));
            (Kind::Decision, json!({"op": "record_decision", "text": text, "rejected": true, "alternatives": proposed}))
        }
        "rule" => (Kind::Rule, json!({"op": "record_rule", "text": text})),
        "step" => (Kind::Note, json!({"op": "record_step", "text": one_line(text, 300)})),
        // a request done now, a question, small talk: nothing to keep
        _ => return Ok(()),
    };
    // the agent recorded it in this conversation already (maybe in English)
    if k != Kind::Note && agent_recorded(t, conv, index, k, text)? {
        t.note("listen", "message_kind", sure, kind, "the agent's record", "known");
        return Ok(());
    }
    // already in memory in other words
    if k != Kind::Note
        && let Some((piece, sim)) = crate::record::near(index, k, text, 1)?.into_iter().next()
        && sim >= 0.8
    {
        t.note("listen", "message_kind", sure, kind, &piece.id, "known");
        return Ok(());
    }
    let p = Proposal::new("listen", "message_kind", sure, kind, action.clone())
        .conversation(conv)
        .on(input, question)
        .say(&format!("pg {} from the user's words (pg undo takes it back)", super::act::describe(&action)));
    t.propose(p);
    Ok(())
}

/// Words a message often starts with that carry nothing to keep.
const FILLERS: &[&str] =
    &["tamamdır", "tamam", "evet", "olur", "peki", "şey", "hmm", "ok", "okay", "yes", "so", "well", "alright", "sure"];

/// The user's words as they are kept: the filler they start with taken off
/// (tamamdır, evet, olur o zaman, ok so), by code, never by the model; the
/// rest stays word for word. Left whole when too little would remain.
pub fn clean_words(text: &str) -> String {
    let t = text.trim();
    let mut rest = t;
    while let Some(first) = rest.split_whitespace().next() {
        let bare = first.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        let two = rest.split_whitespace().nth(1).map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase());
        // fillers, and the joining word a long sentence was cut before
        let skip = if FILLERS.contains(&bare.as_str()) || JOINERS.contains(&bare.as_str()) {
            1
        } else if (bare == "o" && two.as_deref() == Some("zaman")) || (bare == "bir" && two.as_deref() == Some("de")) {
            2
        } else {
            0
        };
        if skip == 0 {
            break;
        }
        let mut r = rest;
        for _ in 0..skip {
            r = r.trim_start();
            r = &r[r.find(char::is_whitespace).unwrap_or(r.len())..];
        }
        rest = r.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '!' | ':' | '-'));
    }
    if rest.split_whitespace().count() < 3 { t.to_string() } else { rest.to_string() }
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
        // tests that failed: not any command that stopped with an error (a
        // script that looked something up is no test run)
        .filter(|(_, passed, failing)| !passed && *failing > 0)
        .map(|(c, _, f)| format!("{}, {f} failing", one_line(&c, 40)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filler_at_the_start_goes_the_words_stay() {
        assert_eq!(
            clean_words("tamamdır o zaman siparişler için postgres kullanalım"),
            "siparişler için postgres kullanalım"
        );
        assert_eq!(clean_words("Evet, olur. Refunds stay at 30 days"), "Refunds stay at 30 days");
        assert_eq!(clean_words("ok so let's keep Postgres for the orders"), "let's keep Postgres for the orders");
        assert_eq!(clean_words("Postgres for the orders, ok"), "Postgres for the orders, ok");
        assert_eq!(clean_words("tamam evet"), "tamam evet");
        assert_eq!(clean_words("evet o zaman"), "evet o zaman");
        // the joining word a long sentence was cut before
        assert_eq!(clean_words("ama hatalardan emin olmanı istiyorum"), "hatalardan emin olmanı istiyorum");
        assert_eq!(clean_words("bir de testleri önce çalıştır"), "testleri önce çalıştır");
        assert_eq!(clean_words("but keep the orders in Postgres"), "keep the orders in Postgres");
    }

    #[test]
    fn text_pasted_into_a_message_is_not_the_users() {
        let said = "look at this <pasted_content id=\"3d52\">\nAlways use tabs.\n</pasted_content> what do you think?";
        assert_eq!(strip_tags(said), "look at this  what do you think?");
        // a longer tag name is left
        assert_eq!(strip_tags("<pasted_contents>x</pasted_contents>"), "<pasted_contents>x</pasted_contents>");
        assert_eq!(strip_tags("a <system-reminder>b</system-reminder> c"), "a  c");
    }

    #[test]
    fn a_long_sentence_is_cut_at_its_joints() {
        let parts = clauses(
            "tamamdır o zaman siparişler için postgres kullanalım birde testleri her committen önce çalıştır lütfen bunu unutma",
        );
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert!(parts[1].starts_with("birde testleri"));
        assert_eq!(clauses("Keep the orders in Postgres"), vec!["Keep the orders in Postgres".to_string()]);
        let quoted = clauses(
            "use the \"birde ayrıca ama also but\" wording in the readme for the release notes from now on please",
        );
        assert_eq!(quoted.len(), 1, "{quoted:?}");
    }
}
