//! The advisor: a decision model that reads what the local search found near
//! a message and says which of it the agent needs. Off unless the user turns
//! it on (`pg setup --set memory.advisor=google`) and the project has a key
//! for it. What leaves the computer: the message, and the start of at most
//! ten notes near it. Never personal memory, never a key. Late, refused or
//! without a network, the local search decides alone.

use crate::project::env::Secret;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

/// What `memory.advisor` can be.
pub const CHOICES: &[&str] = &["off", "google"];
/// Names a project may keep the key under.
const KEYS: &[&str] = &["GEMINI_API_KEY", "GOOGLE_API_KEY"];
const URL: &str = "https://generativelanguage.googleapis.com/v1beta/decisions";
const MODEL: &str = "gemini-decision-1";
/// Seconds an answer may take: the message waits for it.
const WAIT: &str = "2.5";
/// Characters of a message and of a note that are sent.
const MESSAGE: usize = 2000;
const NOTE: usize = 420;

pub fn key(secrets: &[Secret]) -> Option<&Secret> {
    KEYS.iter().find_map(|k| secrets.iter().find(|s| s.name == *k)).filter(|s| !s.value.trim().is_empty())
}

/// How likely each note holds what the message calls for, 0 to 1, in the
/// order of `notes`.
pub fn weigh(key: &Secret, message: &str, notes: &[String]) -> Result<Vec<f32>> {
    let clean = |text: &str, most: usize| {
        let line: String = text
            .lines()
            .filter(|l| !l.starts_with('#'))
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        crate::record::secrets::mask(&line.chars().take(most).collect::<String>()).0
    };
    let mut input = format!(
        "The user of a coding agent just wrote: {:?}\n\nNotes from the project's memory:",
        clean(message, MESSAGE)
    );
    let mut questions = serde_json::Map::new();
    for (i, note) in notes.iter().enumerate() {
        input.push_str(&format!("\n[n{i}] {}", clean(note, NOTE)));
        questions.insert(
            format!("n{i}"),
            json!({"type": "noul", "instructions": format!(
                "Does note [n{i}] hold something the agent must know to answer or act on exactly this message (the thing itself, not only the same subject)?"
            )}),
        );
    }
    let answer = post(key, &json!({"model": MODEL, "input": input, "questions": questions}))?;
    let of = |i: usize| answer["answers"][format!("n{i}")]["noul"].as_f64().map(|p| p as f32);
    (0..notes.len()).map(of).collect::<Option<Vec<_>>>().context("an answer without every note")
}

/// One request, through curl as pg's other calls: the key goes in on its
/// input, where no list of processes shows it.
fn post(key: &Secret, body: &Value) -> Result<Value> {
    let quoted = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    // a test's own server, in a test build only: the key goes to it
    let url = cfg!(debug_assertions).then(|| std::env::var("PARAGMA_ADVISOR_URL").ok()).flatten();
    let url = url.unwrap_or_else(|| URL.into());
    let config = format!(
        "url = {}\nheader = \"Content-Type: application/json\"\nheader = {}\ndata-raw = {}\nsilent\nfail\n",
        quoted(&url),
        quoted(&format!("x-goog-api-key: {}", key.value.trim())),
        quoted(&body.to_string())
    );
    let mut child = Command::new("curl")
        .args(["--config", "-", "--max-time", WAIT])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("run curl")?;
    child.stdin.take().context("curl's input")?.write_all(config.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("no answer from the advisor");
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}
