//! How much of the agent's own usage limits is gone, from the files the
//! agents keep on this computer. Read only, and only the numbers. An agent
//! that keeps none has none here: nothing is said, nothing guessed.
//!
//! - Codex writes them into its conversation's log after every answer.
//! - Claude Code gives them to its status line only. A status line that
//!   keeps them in `~/.claude/limit.json` shares them with pg:
//!   `{"five_hour":{"used_percentage":40,"resets_at":1798086600},
//!   "seven_day":{...},"written_at":1798071850}`

use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Numbers older than this say nothing about now.
const FRESH: i64 = 15 * 60;
/// The end of a log looked through for the last numbers.
const TAIL: u64 = 512 * 1024;

/// One limit: how much of it is used, and when it starts anew.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    /// "5-hour", "weekly".
    pub name: String,
    pub used: f64,
    pub resets_at: i64,
}

/// The limits of the agent a conversation ("claude:...") runs in.
pub fn of(conversation: &str, now: i64) -> Vec<Window> {
    let home = |var: &str, folder: &str| {
        std::env::var_os(var).map(PathBuf::from).or_else(|| std::env::home_dir().map(|h| h.join(folder)))
    };
    match conversation.split(':').next() {
        Some("claude") => home("CLAUDE_CONFIG_DIR", ".claude").map(|h| claude(&h, now)),
        Some("codex") => home("CODEX_HOME", ".codex").map(|h| codex(&h, now)),
        _ => None,
    }
    .unwrap_or_default()
}

fn window(name: &str, used: &Value, resets_at: &Value, now: i64) -> Option<Window> {
    let (used, resets_at) = (used.as_f64()?, resets_at.as_f64()? as i64);
    // past its reset the number is of the window before
    (used.is_finite() && resets_at > now).then(|| Window { name: name.into(), used, resets_at })
}

fn claude(home: &Path, now: i64) -> Vec<Window> {
    let Ok(text) = std::fs::read_to_string(home.join("limit.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return Vec::new() };
    if v["written_at"].as_i64().is_none_or(|at| now - at > FRESH) {
        return Vec::new();
    }
    [("5-hour", &v["five_hour"]), ("weekly", &v["seven_day"])]
        .into_iter()
        .filter_map(|(name, w)| window(name, &w["used_percentage"], &w["resets_at"], now))
        .collect()
}

fn codex(home: &Path, now: i64) -> Vec<Window> {
    let Some(log) = latest_log(&home.join("sessions")) else { return Vec::new() };
    let fresh = std::fs::metadata(&log)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .is_some_and(|t| now - t.as_secs() as i64 <= FRESH);
    if !fresh {
        return Vec::new();
    }
    let Some(end) = tail(&log) else { return Vec::new() };
    let last = end.lines().rev().filter(|l| l.contains("\"rate_limits\"")).find_map(|l| {
        let limits = serde_json::from_str::<Value>(l).ok()?["payload"]["rate_limits"].take();
        limits["primary"].is_object().then_some(limits)
    });
    let Some(limits) = last else { return Vec::new() };
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|k| {
            let w = &limits[k];
            let name = match w["window_minutes"].as_i64()? {
                10_080 => "weekly".to_string(),
                m if m % 60 == 0 => format!("{}-hour", m / 60),
                m => format!("{m}-minute"),
            };
            window(&name, &w["used_percent"], &w["resets_at"], now)
        })
        .collect()
}

/// The log written last: the folders are years, months and days.
fn latest_log(sessions: &Path) -> Option<PathBuf> {
    let mut at = sessions.to_path_buf();
    for _ in 0..3 {
        at = std::fs::read_dir(&at).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).max()?;
    }
    std::fs::read_dir(at)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
}

fn tail(file: &Path) -> Option<String> {
    let mut f = std::fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    f.take(TAIL).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}
