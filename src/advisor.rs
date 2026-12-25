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

/// The projects the advisor cannot work in: it is on, and they keep no key
/// for it (each project has keys of its own).
pub fn without_a_key(home: &crate::project::Home) -> Vec<String> {
    if crate::settings::Settings::load(home).advisor == "off" {
        return Vec::new();
    }
    let links = crate::state::links::Links::load(home);
    home.projects()
        .into_iter()
        .filter(|p| {
            let folders: Vec<std::path::PathBuf> = links.folders_of(&p.name).into_iter().map(Into::into).collect();
            key(&crate::project::env::everywhere(p, &folders)).is_none()
        })
        .map(|p| p.name)
        .collect()
}

/// How a project gets the advisor's key.
pub const GIVE_A_KEY: &str = "pg -p <project> write --secret \"Gemini Api Key\"";

/// Whether the user said something to keep about them. Of 36 messages in
/// three languages it told 15 of 16 such ones, and none of the others.
const LASTING: &str = "Does the user state something lasting in this message: a wish or rule for how the agent should work, a correction of how it works, or a fact about themselves, that will still hold in later conversations and other projects (not just an instruction for the task at hand)?";

/// What the advisor says of a message, each from 0 to 1.
pub struct Advice {
    /// How likely each note holds what the message calls for, in their order.
    pub notes: Vec<f32>,
    /// How likely the user stated something lasting about themselves.
    pub lasting: f32,
}

pub fn weigh(key: &Secret, message: &str, notes: &[String]) -> Result<Advice> {
    let clean = |text: &str, most: usize| {
        let line: String = text
            .lines()
            .filter(|l| !l.starts_with('#'))
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        // masked before it is cut: half a key is not known as one
        crate::record::secrets::mask(&line).0.chars().take(most).collect::<String>()
    };
    let mut input = format!("The user of a coding agent just wrote: {:?}", clean(message, MESSAGE));
    if !notes.is_empty() {
        input.push_str("\n\nNotes from the project's memory:");
    }
    let mut questions = serde_json::Map::new();
    questions.insert("lasting".into(), json!({"type": "noul", "instructions": LASTING}));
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
    let of = |name: &str| answer["answers"][name]["noul"].as_f64().map(|p| p as f32);
    let notes = (0..notes.len()).map(|i| of(&format!("n{i}"))).collect::<Option<Vec<_>>>();
    Ok(Advice { notes: notes.context("an answer without every note")?, lasting: of("lasting").unwrap_or(0.0) })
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
