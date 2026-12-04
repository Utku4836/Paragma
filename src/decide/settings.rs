//! The autonomous mode's settings (`~/.paragma/autonomy.json`) and its key
//! (`~/.paragma/paragma.env`, this computer only, never synced or shown).
//!
//! Off by default: without a key, or with the mode off, pg works as it
//! always did. `PARAGMA_AUTONOMY` overrides the file: `off`, `dry` (only
//! log what it would do), `now` (on, and the work done at once in the same
//! process: tests).

use crate::project::Home;
use anyhow::Result;
use serde_json::{Value, json};
use std::path::PathBuf;

/// What the decision model may be shown, each asked for on its own.
pub const SOURCES: &[(&str, &str)] = &[
    ("writes", "what agents write with pg write"),
    ("conversations", "the conversations of Claude Code and Codex on a linked project"),
    ("code", "the changes to a linked project's code"),
];

/// The kinds of work, each can be turned off.
pub const JOBS: &[(&str, &str)] = &[
    ("sort", "what is written: its kind, its folder, the same thing written twice, a decision replaced"),
    ("scan", "text that tries to steer an agent"),
    ("listen", "decisions, steps, rules and corrections from the conversations, in the user's words"),
    ("context", "the notes a message of the user needs, given with it (hooks)"),
    ("code", "skills for an error, notes a code change made wrong, changes against a rule"),
    ("tidy", "once a day: steps left open, notes no longer of use to the archive, notes in the wrong folder"),
    (
        "upkeep",
        "folders and notes in order: big folders split, one-note folders gathered, notes said twice merged, mixed notes split, bad names, broken links",
    ),
];

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    Off,
    /// Decides and logs what it would do, changes nothing.
    Dry,
    On,
    /// On, and the work done at once in the calling process (tests).
    Now,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub mode: Mode,
    pub provider: String,
    pub model: String,
    /// Sources the user allowed.
    pub allowed: Vec<String>,
    /// Jobs turned off.
    pub jobs_off: Vec<String>,
    /// Projects the mode is off in.
    pub projects_off: Vec<String>,
    /// At or above: pg does it. Below `ask`: nothing.
    pub act: f64,
    pub ask: f64,
    /// Layered orchestration: the jobs only stage actions, an action
    /// reviewer approves them before they are applied (gate.rs).
    pub layered: bool,
    /// Commits of the linked code also kept as lines in the project's
    /// `changes.log` (the links are kept either way).
    pub commits_file: bool,
    /// Most tokens sent to the model in a day, in a project (none: no cap).
    pub token_cap: Option<u64>,
}

/// Defaults from the tests (2026-12-02): no wrong answer at or above 0.9.
pub const ACT: f64 = 0.9;
pub const ASK: f64 = 0.6;

pub const PROVIDERS: &[(&str, &str, &str)] = &[
    // name, default model, key variable
    ("gemini", "gemini-decision-1", "GEMINI_API_KEY"),
    ("openrouter", "typesafe/jev-1.14", "OPENROUTER_API_KEY"),
];

fn file(home: &Home) -> PathBuf {
    home.root.join("autonomy.json")
}

pub fn key_file(home: &Home) -> PathBuf {
    home.root.join("paragma.env")
}

impl Settings {
    pub fn load(home: &Home) -> Settings {
        let v: Value =
            std::fs::read_to_string(file(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let list = |k: &str| -> Vec<String> {
            v[k].as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        let provider =
            v["provider"].as_str().filter(|p| PROVIDERS.iter().any(|(n, _, _)| n == p)).unwrap_or("gemini").to_string();
        let model = v["model"].as_str().filter(|m| !m.is_empty()).map(str::to_string).unwrap_or_else(|| {
            PROVIDERS.iter().find(|(n, _, _)| *n == provider).map(|(_, m, _)| m.to_string()).unwrap_or_default()
        });
        let mut mode = match v["mode"].as_str() {
            Some("on") => Mode::On,
            Some("dry") => Mode::Dry,
            _ => Mode::Off,
        };
        match std::env::var("PARAGMA_AUTONOMY").unwrap_or_default().as_str() {
            "off" => mode = Mode::Off,
            "dry" => mode = Mode::Dry,
            "on" => mode = Mode::On,
            "now" => mode = Mode::Now,
            _ => {}
        }
        Settings {
            mode,
            provider,
            model,
            allowed: if v["allowed"].is_array() { list("allowed") } else { Vec::new() },
            jobs_off: list("jobs_off"),
            projects_off: list("projects_off"),
            act: v["act"].as_f64().filter(|x| (0.5..=1.0).contains(x)).unwrap_or(ACT),
            ask: v["ask"].as_f64().filter(|x| (0.0..=1.0).contains(x)).unwrap_or(ASK),
            layered: v["layered"].as_bool().unwrap_or(false),
            commits_file: v["commits_file"].as_bool().unwrap_or(false),
            token_cap: v["token_cap"].as_u64().filter(|c| *c > 0),
        }
    }

    pub fn save(&self, home: &Home) -> Result<()> {
        let mode = match self.mode {
            Mode::Off => "off",
            Mode::Dry => "dry",
            Mode::On | Mode::Now => "on",
        };
        let mut v = json!({
            "mode": mode,
            "provider": self.provider,
            "model": self.model,
            "allowed": self.allowed,
            "jobs_off": self.jobs_off,
            "projects_off": self.projects_off,
            "layered": self.layered,
            "commits_file": self.commits_file,
            "token_cap": self.token_cap,
        });
        if self.act != ACT {
            v["act"] = json!(self.act);
        }
        if self.ask != ASK {
            v["ask"] = json!(self.ask);
        }
        std::fs::create_dir_all(&home.root)?;
        crate::project::files::write_atomic(&file(home), format!("{}\n", serde_json::to_string_pretty(&v)?).as_bytes())
    }

    /// Whether the mode works for a project and a job, from a source.
    pub fn works(&self, project: &str, job: &str, source: &str) -> bool {
        self.mode != Mode::Off
            && !self.jobs_off.iter().any(|j| j == job)
            && !self.projects_off.iter().any(|p| p == project)
            && self.allowed.iter().any(|s| s == source)
    }

    pub fn key_var(&self) -> &'static str {
        PROVIDERS.iter().find(|(n, _, _)| *n == self.provider).map(|(_, _, k)| *k).unwrap_or("GEMINI_API_KEY")
    }

    /// The other provider, when its key is there too: the action reviewer
    /// is then the model that did not do the work. (provider, model, key)
    pub fn second(&self, home: &Home) -> Option<Settings> {
        let (name, model, var) = PROVIDERS.iter().find(|(n, _, _)| *n != self.provider)?;
        key(home, var)?;
        Some(Settings { provider: name.to_string(), model: model.to_string(), ..self.clone() })
    }

    /// The line to act at for a kind of action, before anything is learnt:
    /// by what it costs when wrong (a note in the wrong folder is cheap, a
    /// note archived by mistake is not seen again).
    pub fn base_line(&self, op: &str) -> f64 {
        let offset = match op {
            "move" | "record_note" => -0.05,
            "retire" | "over" => 0.03,
            "archive" => 0.05,
            _ => 0.0,
        };
        // to the hundredth: 0.9 + 0.05 is 0.9500000000000001 otherwise, and
        // an answer of exactly 0.95 would fall short of it
        (((self.act + offset) * 100.0).round() / 100.0).clamp(0.5, 0.99)
    }
}

/// The provider's key: the environment first, else this computer's
/// `paragma.env`. Never printed.
pub fn key(home: &Home, var: &str) -> Option<String> {
    if let Ok(k) = std::env::var(var)
        && !k.trim().is_empty()
    {
        return Some(k.trim().to_string());
    }
    let text = std::fs::read_to_string(key_file(home)).ok()?;
    text.lines().find_map(|l| {
        let (n, v) = l.trim().split_once('=')?;
        (n.trim() == var).then(|| v.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty())
    })
}

/// Keeps the key in this computer's `paragma.env` (replacing the one there).
pub fn set_key(home: &Home, var: &str, value: &str) -> Result<()> {
    let path = key_file(home);
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = old
        .lines()
        .filter(|l| l.trim().split_once('=').is_none_or(|(n, _)| n.trim() != var))
        .map(str::to_string)
        .collect();
    if lines.is_empty() {
        lines.push("# Keys of Paragma's autonomous mode on this computer: never synced, never shown.".into());
    }
    if !value.is_empty() {
        lines.push(format!("{var}={value}"));
    }
    std::fs::create_dir_all(&home.root)?;
    crate::project::files::write_atomic(&path, format!("{}\n", lines.join("\n")).as_bytes())?;
    crate::project::env::private_file(&path);
    Ok(())
}

/// The values the decision model must never see: this computer's keys and
/// the project's secrets.
pub fn secret_values(home: &Home, project: Option<&crate::project::Project>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, _, var) in PROVIDERS {
        if let Some(k) = key(home, var) {
            out.push(k);
        }
    }
    if let Some(p) = project {
        out.extend(crate::project::env::load(p).into_iter().map(|s| s.value));
    }
    out.retain(|v| v.len() >= 6);
    out
}
