//! What the user typed in past conversations, read from the logs the agents
//! keep on this computer. Only reads, and skips what it cannot parse.

use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub struct Message {
    /// "2026-12-24", or "" when the log does not say.
    pub day: String,
    pub text: String,
}

/// Shorter than this, a message is an answer and no wish.
const SHORT: usize = 15;
/// Longer than this it is mostly something pasted: its start is enough.
const LONG: usize = 1500;

/// Of Claude Code and Codex, newest first, each text once.
pub fn all() -> Vec<Message> {
    let mut out = Vec::new();
    for file in logs(&super::claude_home().join("projects"), 1) {
        read(&file, "\"user\"", claude, &mut out);
    }
    for file in logs(&super::codex_home().join("sessions"), 3) {
        read(&file, "\"user\"", codex, &mut out);
    }
    out.sort_by(|a, b| b.day.cmp(&a.day));
    let mut seen = std::collections::HashSet::new();
    out.retain(|m| seen.insert(m.text.to_lowercase()));
    out
}

/// The .jsonl files `depth` folders down.
fn logs(root: &Path, depth: usize) -> Vec<PathBuf> {
    let list = |d: &PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let mut folders = vec![root.to_path_buf()];
    for _ in 0..depth {
        folders = folders.iter().flat_map(list).filter(|p| p.is_dir()).collect();
    }
    folders.iter().flat_map(list).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect()
}

/// The lines that hold `with` are parsed, the others (most of a log) not.
fn read(file: &Path, with: &str, text_of: fn(&Value) -> Option<String>, out: &mut Vec<Message>) {
    let Ok(f) = std::fs::File::open(file) else { return };
    let mut lines = BufReader::with_capacity(1 << 20, f);
    let mut line = Vec::new();
    loop {
        line.clear();
        match lines.read_until(b'\n', &mut line) {
            Ok(n) if n > 0 => {}
            _ => return,
        }
        // (a picture in a message makes a line of megabytes)
        let start = &line[..line.len().min(4096)];
        if !start.windows(with.len()).any(|w| w == with.as_bytes()) {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
        let Some(text) = text_of(&v).and_then(|t| typed(&t)) else { continue };
        let day = v["timestamp"].as_str().and_then(|t| t.get(..10)).unwrap_or("").to_string();
        out.push(Message { day, text });
    }
}

fn claude(v: &Value) -> Option<String> {
    if v["type"] != "user" || v["isMeta"] == true || v["isSidechain"] == true || v["isCompactSummary"] == true {
        return None;
    }
    texts(&v["message"]["content"], "text")
}

fn codex(v: &Value) -> Option<String> {
    let p = &v["payload"];
    if v["type"] != "response_item" || p["type"] != "message" || p["role"] != "user" {
        return None;
    }
    texts(&p["content"], "input_text")
}

fn texts(content: &Value, kind: &str) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    let parts = content.as_array()?.iter().filter(|p| p["type"] == kind).filter_map(|p| p["text"].as_str());
    Some(parts.collect::<Vec<_>>().join("\n"))
}

/// The user's own words in a message: without the blocks a program put in
/// (`<system-reminder>...`), nothing when that is all there is.
fn typed(message: &str) -> Option<String> {
    let mut rest = message.trim().to_string();
    while let Some((from, to)) = block(&rest) {
        rest.replace_range(from..to, " ");
    }
    let text = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    let by_a_program = text.starts_with('<')
        || text.starts_with("[Request interrupted")
        || text.starts_with("This session is being continued")
        || text.starts_with("# AGENTS.md instructions");
    (!by_a_program && text.chars().count() >= SHORT).then(|| text.chars().take(LONG).collect())
}

/// Where the first block in tags of two or more words stands.
fn block(text: &str) -> Option<(usize, usize)> {
    text.match_indices('<').find_map(|(i, _)| {
        let name: String =
            text[i + 1..].chars().take_while(|c| c.is_ascii_lowercase() || matches!(c, '-' | '_')).collect();
        if !name.contains(['-', '_']) {
            return None;
        }
        let end = format!("</{name}>");
        Some((i, i + text[i..].find(&end)? + end.len()))
    })
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/agents/said.rs"]
mod tests;
