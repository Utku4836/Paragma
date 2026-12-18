//! Paragma's settings (`~/.paragma/config.toml`, every setting in one file
//! with what it does) and the decision model's keys (`~/.paragma/paragma.env`,
//! this computer only, never synced or shown).
//!
//! Off by default: without a key, or with the mode off, pg works as it
//! always did. `PARAGMA_AUTONOMY` overrides the file: `off`, `dry` (only
//! log what it would do), `now` (on, and the work done at once in the same
//! process: tests).

use crate::project::Home;
use anyhow::Result;
use serde_json::Value;
use std::path::PathBuf;

/// What the decision model may be shown, each asked for on its own.
pub const SOURCES: &[(&str, &str)] = &[
    ("writes", "what agents write with pg write"),
    ("conversations", "legacy setting; automatic conversation collection is retired"),
    ("code", "the changes to a linked project's code"),
];

/// The kinds of work, each can be turned off.
pub const JOBS: &[(&str, &str)] = &[
    ("sort", "what is written: its kind, its folder, the same thing written twice, a decision replaced"),
    ("scan", "text that tries to steer an agent"),
    ("listen", "legacy setting; automatic conversation extraction is retired"),
    ("context", "legacy setting; prompt-triggered context selection is retired"),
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
    /// Optional independent model on the chosen provider. Empty reuses
    /// the selected worker model for a separate review pass.
    pub review_model: String,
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
    /// The pg screen's colours: auto, dark or light.
    pub theme: String,
    /// The pg screen's icons: auto, nerd (a Nerd Font's) or plain.
    pub icons: String,
    /// The pg screen's panes: the left one's share of the width, in percent
    /// (Notes: the tree; Home: the first column), set by dragging their edge.
    pub notes_split: u16,
    pub home_split: u16,
    /// A key change has not yet durably committed its matching policy.
    pub(super) binding_pending: bool,
    /// Lines of config.toml pg could not read (pg doctor shows them).
    pub problems: Vec<String>,
}

/// A key's line in config.toml once it is in paragma.env.
pub const SAVED: &str = "saved";

pub(crate) const RECOVER_BINDING: &str =
    "Decision is paused after an incomplete key update. Run pg setup --autonomy off --allow none to reset sharing.";

/// Where a comment starts on a line of config.toml.
fn pad(s: &str) -> String {
    " ".repeat(30usize.saturating_sub(s.chars().count()).max(1))
}

/// Defaults from the tests (2026-12-02): no wrong answer at or above 0.9.
pub const ACT: f64 = 0.9;
pub const ASK: f64 = 0.6;

pub const PROVIDERS: &[(&str, &str, &str)] = &[
    // name, default model, key variable
    ("gemini", "auto", "GEMINI_API_KEY"),
    ("openrouter", "auto", "OPENROUTER_API_KEY"),
];

/// Every setting of Paragma in one file pg reads on every run; the pg
/// screen and pg setup write it.
pub fn file(home: &Home) -> PathBuf {
    home.root.join("config.toml")
}

/// Where the autonomous mode's settings were before 0.7.8: moved into
/// config.toml the first time it is read.
fn old_file(home: &Home) -> PathBuf {
    home.root.join("autonomy.json")
}

pub fn key_file(home: &Home) -> PathBuf {
    home.root.join("paragma.env")
}

/// How the pg screen picks its colours.
pub const THEMES: &[&str] = &["auto", "dark", "light"];

/// `section.name` → the value as written (quotes taken off), with the
/// lines pg could not read.
fn parse(text: &str) -> (std::collections::HashMap<String, String>, Vec<String>) {
    let mut out = std::collections::HashMap::new();
    let mut bad = Vec::new();
    let mut section = String::new();
    for (i, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim().to_string();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_string();
            continue;
        }
        match line.split_once('=') {
            Some((k, v)) if !k.trim().is_empty() => {
                out.insert(format!("{section}.{}", k.trim()), v.trim().trim_matches('"').to_string());
            }
            _ if section == "keys" => bad.push(format!("line {}: invalid key setting", i + 1)),
            _ => bad.push(format!("line {}: {}", i + 1, raw.trim())),
        }
    }
    (out, bad)
}

/// A line without its `# comment` (a # inside quotes is kept).
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..i],
            _ => {}
        }
    }
    line
}

fn on_off(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" => Some(true),
        "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// The settings as autonomy.json kept them (before 0.7.8).
fn from_json(v: &Value) -> Settings {
    let list = |k: &str| -> Vec<String> {
        v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    let provider =
        v["provider"].as_str().filter(|p| PROVIDERS.iter().any(|(n, _, _)| n == p)).unwrap_or("gemini").to_string();
    let model =
        v["model"].as_str().filter(|m| !m.is_empty()).map(str::to_string).unwrap_or_else(|| default_model(&provider));
    Settings {
        mode: match v["mode"].as_str() {
            Some("on") => Mode::On,
            Some("dry") => Mode::Dry,
            _ => Mode::Off,
        },
        provider,
        model,
        review_model: String::new(),
        allowed: list("allowed"),
        jobs_off: list("jobs_off"),
        projects_off: list("projects_off"),
        act: v["act"].as_f64().filter(|x| (0.5..=1.0).contains(x)).unwrap_or(ACT),
        ask: v["ask"].as_f64().filter(|x| (0.0..=1.0).contains(x)).unwrap_or(ASK),
        layered: v["layered"].as_bool().unwrap_or(false),
        commits_file: v["commits_file"].as_bool().unwrap_or(false),
        token_cap: v["token_cap"].as_u64().filter(|c| *c > 0),
        theme: "auto".into(),
        icons: "auto".into(),
        notes_split: 34,
        home_split: 55,
        binding_pending: false,
        problems: Vec::new(),
    }
}

fn default_model(provider: &str) -> String {
    PROVIDERS.iter().find(|(n, _, _)| *n == provider).map(|(_, m, _)| m.to_string()).unwrap_or_default()
}

impl Settings {
    pub fn load(home: &Home) -> Settings {
        // Keep ordinary status reads free of writes and locks. Migration
        // is a writer; acquire the same lock and re-read inside it.
        if let Ok(text) = std::fs::read_to_string(file(home))
            && text.contains("[autonomy]")
        {
            let (settings, keys) = Self::from_text(&text);
            if keys.is_empty() {
                return settings.with_runtime_mode();
            }
        }
        if !home.root.exists() {
            return from_json(&Value::Null).with_runtime_mode();
        }
        let settings = lock_settings(home).and_then(|_lock| Self::load_locked(home)).unwrap_or_else(|_| {
            let mut defaults = from_json(&Value::Null);
            defaults.problems.push("settings could not be read or migrated; no data sources are enabled".into());
            defaults
        });
        settings.with_runtime_mode()
    }

    fn with_runtime_mode(mut self) -> Self {
        self.effective_mode(&std::env::var("PARAGMA_AUTONOMY").unwrap_or_default());
        self
    }

    fn effective_mode(&mut self, runtime: &str) {
        if self.binding_pending {
            self.mode = Mode::Off;
            self.allowed.clear();
            self.problems.push(RECOVER_BINDING.into());
            return;
        }
        match runtime {
            "off" => self.mode = Mode::Off,
            "dry" => self.mode = Mode::Dry,
            "on" => self.mode = Mode::On,
            "now" => self.mode = Mode::Now,
            _ => {}
        }
    }

    pub(crate) fn binding_pending(&self) -> bool {
        self.binding_pending
    }

    fn load_locked(home: &Home) -> Result<Self> {
        match std::fs::read_to_string(file(home)) {
            Ok(text) if text.contains("[autonomy]") => {
                let (settings, keys) = Self::from_text(&text);
                if !settings.binding_pending {
                    for (var, key) in keys {
                        migrate_key_locked(home, var, &key)?;
                    }
                }
                return Ok(settings);
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let old: Value = std::fs::read_to_string(old_file(home))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null);
        let settings = from_json(&old);
        settings.save_locked(home)?;
        if old.is_object() {
            let _ = std::fs::remove_file(old_file(home));
        }
        Ok(settings)
    }

    /// Apply just the caller's edit to the current saved configuration.
    /// No key checks, user input or model calls while holding this lock.
    pub(crate) fn edit(home: &Home, key: Option<&str>, change: impl FnOnce(&mut Self) -> Result<bool>) -> Result<Self> {
        Self::edit_or_recover(home, key, false, change)
    }

    pub(crate) fn edit_or_recover(
        home: &Home,
        key: Option<&str>,
        reset_sharing: bool,
        change: impl FnOnce(&mut Self) -> Result<bool>,
    ) -> Result<Self> {
        let _lock = lock_settings(home)?;
        let mut settings = Self::load_locked(home)?;
        let changed = change(&mut settings)?;
        if settings.binding_pending {
            // Only explicit global off + no sources can clear a marker.
            // Never restore a previous or partly applied permission set.
            anyhow::ensure!(
                reset_sharing && key.is_none() && settings.mode == Mode::Off && settings.allowed.is_empty(),
                "{RECOVER_BINDING}"
            );
            settings.binding_pending = false;
            settings.save_binding_locked(home)?;
        } else if let Some(key) = key {
            anyhow::ensure!(!key.chars().any(char::is_control), "a key must be a single line");
            // A key-only change, including the TUI control, should not
            // rewrite unrelated hand-edited settings.
            let original = (!changed).then(|| std::fs::read_to_string(file(home))).transpose()?;
            settings.commit_key_edit(home, original.as_deref(), !key.is_empty(), |var| {
                save_key_record(home, var, key, false).map(|_| ())
            })?;
        } else if changed {
            settings.save_locked(home)?;
        }
        Ok(settings)
    }

    /// Publish a durable denied policy before touching the second file.
    /// A process interruption leaves either the old complete binding, a
    /// paused binding, or the complete new one. The paused config denies
    /// sources even to older readers that do not recognize the marker.
    fn commit_key_edit(
        &self,
        home: &Home,
        original: Option<&str>,
        present: bool,
        write_key: impl FnOnce(&str) -> Result<()>,
    ) -> Result<()> {
        let mut paused = self.clone();
        paused.mode = Mode::Off;
        paused.allowed.clear();
        paused.binding_pending = true;
        paused.save_binding_locked(home)?;
        write_key(self.key_var())?;
        if let Some(text) = original {
            let updated = key_indicator(text, self.key_var(), present);
            crate::project::files::write_private_durable(&file(home), updated.as_bytes())
        } else {
            self.save_binding_locked(home)
        }
    }

    /// Decisions must not pair permissions from before an edit with a
    /// credential read from after it, or the reverse.
    pub(super) fn decision_binding(home: &Home) -> Result<(Self, Option<String>)> {
        let _lock = lock_settings(home)?;
        let settings = Self::load_locked(home)?.with_runtime_mode();
        let key = if settings.mode == Mode::Off || settings.binding_pending {
            None
        } else {
            active_key(home, settings.key_var())
        };
        Ok((settings, key))
    }

    /// Parse without side effects. Legacy keys are applied only while
    /// reading the latest settings under the writer lock.
    fn from_text(text: &str) -> (Settings, Vec<(&'static str, String)>) {
        let (v, mut problems) = parse(text);
        let get = |k: &str| v.get(k).map(String::as_str);
        let mut bad =
            |k: &str, val: &str, want: &str| problems.push(format!("{k} = {val}: {want}; the default is used"));
        let flag = |k: &str, default: bool, bad: &mut dyn FnMut(&str, &str, &str)| match get(k) {
            None => default,
            Some(x) => on_off(x).unwrap_or_else(|| {
                bad(k, x, "on or off");
                default
            }),
        };
        let mode = match get("autonomy.mode") {
            None | Some("off") => Mode::Off,
            Some("dry") => Mode::Dry,
            Some("on") => Mode::On,
            Some(x) => {
                bad("autonomy.mode", x, "off, dry or on");
                Mode::Off
            }
        };
        let provider = match get("autonomy.provider") {
            None => "gemini".to_string(),
            Some(p) if PROVIDERS.iter().any(|(n, _, _)| *n == p) => p.to_string(),
            Some(x) => {
                bad("autonomy.provider", x, "gemini or openrouter");
                "gemini".to_string()
            }
        };
        let mut model = get("autonomy.model")
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| default_model(&provider));
        // Only migrate the old generated defaults (including their exact
        // comment), not a hand-written model pin. These IDs are migration
        // markers, never a list of models to call.
        if matches!(
            (provider.as_str(), model.as_str()),
            ("gemini", "gemini-decision-1") | ("openrouter", "typesafe/jev-1.14")
        ) && text.lines().any(|line| {
            line.split_once('#').is_some_and(|(key, comment)| {
                key.trim() == format!("model = \"{model}\"") && comment.trim() == "the decision model"
            })
        }) {
            model = default_model(&provider);
        }
        let number = |k: &str,
                      range: std::ops::RangeInclusive<f64>,
                      default: f64,
                      bad: &mut dyn FnMut(&str, &str, &str)| match get(k) {
            None => default,
            Some(x) => match x.parse::<f64>() {
                Ok(n) if range.contains(&n) => n,
                _ => {
                    bad(k, x, &format!("a number from {} to {}", range.start(), range.end()));
                    default
                }
            },
        };
        let act = number("autonomy.act", 0.5..=1.0, ACT, &mut bad);
        let ask = number("autonomy.ask", 0.0..=1.0, ASK, &mut bad);
        let token_cap = match get("autonomy.token_cap") {
            None => None,
            Some(x) => match x.parse::<u64>() {
                Ok(n) => (n > 0).then_some(n),
                Err(_) => {
                    bad("autonomy.token_cap", x, "a whole number (0: no cap)");
                    None
                }
            },
        };
        let projects_off: Vec<String> = get("autonomy.projects_off")
            .map(|x| {
                x.trim_start_matches('[')
                    .trim_end_matches(']')
                    .split(',')
                    .map(|p| p.trim().trim_matches('"').to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let layered = flag("autonomy.layered", false, &mut bad);
        let commits_file = flag("autonomy.commits_file", false, &mut bad);
        let allowed: Vec<String> = SOURCES
            .iter()
            .filter(|(n, _)| flag(&format!("sees.{n}"), false, &mut bad))
            .map(|(n, _)| n.to_string())
            .collect();
        let jobs_off: Vec<String> = JOBS
            .iter()
            .filter(|(n, _)| !flag(&format!("work.{n}"), true, &mut bad))
            .map(|(n, _)| n.to_string())
            .collect();
        let theme = match get("screen.theme") {
            None => "auto".to_string(),
            Some(t) if THEMES.contains(&t) => t.to_string(),
            Some(x) => {
                bad("screen.theme", x, "auto, dark or light");
                "auto".to_string()
            }
        };
        let icons = match get("screen.icons") {
            None => "auto".to_string(),
            Some(t) if ["auto", "nerd", "plain"].contains(&t) => t.to_string(),
            Some(x) => {
                bad("screen.icons", x, "auto, nerd or plain");
                "auto".to_string()
            }
        };
        let split = |k: &str, default: u16, bad: &mut dyn FnMut(&str, &str, &str)| match get(k) {
            None => default,
            Some(x) => match x.parse::<u16>() {
                Ok(n) if (20..=80).contains(&n) => n,
                _ => {
                    bad(k, x, "a share of the width from 20 to 80");
                    default
                }
            },
        };
        let notes_split = split("screen.notes_split", 34, &mut bad);
        let home_split = split("screen.home_split", 55, &mut bad);
        let s = Settings {
            mode,
            provider,
            model,
            review_model: get("autonomy.review_model").unwrap_or_default().to_string(),
            allowed,
            jobs_off,
            projects_off,
            act,
            ask,
            layered,
            commits_file,
            token_cap,
            theme,
            icons,
            notes_split,
            home_split,
            binding_pending: get("autonomy.binding_pending").is_some_and(|v| v != "off"),
            problems,
        };
        let keys = PROVIDERS
            .iter()
            .filter_map(|(name, _, var)| {
                get(&format!("keys.{name}"))
                    .map(str::trim)
                    .filter(|k| !k.is_empty() && *k != SAVED)
                    .map(|key| (*var, key.to_string()))
            })
            .collect();
        (s, keys)
    }

    fn save_locked(&self, home: &Home) -> Result<()> {
        crate::project::files::write_private_atomic(&file(home), self.text(home).as_bytes())
    }

    fn save_binding_locked(&self, home: &Home) -> Result<()> {
        crate::project::files::write_private_durable(&file(home), self.text(home).as_bytes())
    }

    /// config.toml as pg writes it: every setting with what it does.
    pub fn text(&self, home: &Home) -> String {
        let mode = match self.mode {
            Mode::Off => "off",
            Mode::Dry => "dry",
            Mode::On | Mode::Now => "on",
        };
        let oo = |b: bool| if b { "on" } else { "off" };
        let mut t = String::new();
        t.push_str("# Paragma's settings. pg reads this file on every run; the pg screen and\n");
        t.push_str("# pg setup write it. Change a value and save: it holds from the next pg\n");
        t.push_str("# command. A value pg cannot read is left out (pg doctor names it).\n\n");
        t.push_str("[autonomy]\n");
        if self.binding_pending {
            t.push_str("binding_pending = \"on\" # Decision stays paused until sharing is reset\n");
        }
        t.push_str(&format!(
            "mode = \"{mode}\"{}# off | dry (only logs what it would do) | on\n",
            pad(&format!("mode = \"{mode}\""))
        ));
        let line = |k: &str, v: String, about: &str| format!("{k} = {v}{}# {about}\n", pad(&format!("{k} = {v}")));
        t.push_str(&line(
            "provider",
            format!("\"{}\"", self.provider),
            "gemini | openrouter: the decision model's provider",
        ));
        t.push_str(&line(
            "model",
            format!("\"{}\"", self.model),
            "auto discovers a compatible decision model; an ID pins it",
        ));
        t.push_str(&line(
            "review_model",
            format!("\"{}\"", self.review_model),
            "same-provider review ID; empty keeps the default reviewer",
        ));
        t.push_str(&line(
            "layered",
            oo(self.layered).into(),
            "the jobs propose, an action reviewer approves before anything is done",
        ));
        t.push_str(&line("act", format!("{}", self.act), "pg does it at or above this certainty (0.5 to 1)"));
        t.push_str(&line("ask", format!("{}", self.ask), "pg asks at or above this, below act; below it nothing"));
        t.push_str(&line(
            "token_cap",
            format!("{}", self.token_cap.unwrap_or(0)),
            "most tokens sent to the model a day in a project (0: no cap)",
        ));
        t.push_str(&line(
            "commits_file",
            oo(self.commits_file).into(),
            "the linked code's commits also as lines in changes.log",
        ));
        let projects = self.projects_off.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(", ");
        t.push_str(&line("projects_off", format!("[{projects}]"), "projects the mode is off in"));
        t.push_str("\n[sees]  # what the decision model may be shown\n");
        for (n, about) in SOURCES {
            t.push_str(&line(n, oo(self.allowed.iter().any(|a| a == n)).into(), about));
        }
        t.push_str("\n[work]  # the kinds of work it does\n");
        for (n, about) in JOBS {
            t.push_str(&line(n, oo(!self.jobs_off.iter().any(|j| j == n)).into(), about));
        }
        t.push_str("\n[keys]\n");
        t.push_str("# Legacy key import is one-time. Add, replace, or remove a key in pg setup\n");
        t.push_str("# or use pg setup --autonomy-key -. Keys stay on this computer.\n");
        for (name, _, var) in PROVIDERS {
            let v = if stored_key(home, var).is_some() { SAVED } else { "" };
            t.push_str(&format!("{name} = \"{v}\"\n"));
        }
        t.push_str("\n[screen]\n");
        t.push_str(&line(
            "theme",
            format!("\"{}\"", self.theme),
            "auto (the terminal's background) | dark | light: the pg screen's colours",
        ));
        t.push_str(&line(
            "icons",
            format!("\"{}\"", self.icons),
            "auto (nerd where the terminal is known to show them) | nerd | plain: the pg screen's icons",
        ));
        t.push_str(&line(
            "notes_split",
            self.notes_split.to_string(),
            "Notes: the tree's share of the width in percent (drag the edge between them)",
        ));
        t.push_str(&line(
            "home_split",
            self.home_split.to_string(),
            "Home: the first column's share of the width in percent (drag the edge)",
        ));
        t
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

    /// Merely having a second provider key is not permission to route
    /// project material to another service.
    pub fn reviewer(&self) -> Settings {
        if self.review_model.is_empty() {
            self.clone()
        } else {
            Settings { model: self.review_model.clone(), ..self.clone() }
        }
    }

    pub(super) fn same_decision_policy(&self, current: &Self) -> bool {
        self.mode == current.mode
            && self.provider == current.provider
            && self.model == current.model
            && self.review_model == current.review_model
            && self.allowed == current.allowed
            && self.jobs_off == current.jobs_off
            && self.projects_off == current.projects_off
            && self.act == current.act
            && self.ask == current.ask
            && self.layered == current.layered
            && self.commits_file == current.commits_file
            && self.token_cap == current.token_cap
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
    // Legacy inline keys migrate through the shared settings writer lock.
    if std::fs::read_to_string(file(home)).is_ok_and(|t| t.contains("[keys]")) {
        Settings::load(home);
    }
    active_key(home, var)
}

fn active_key(home: &Home, var: &str) -> Option<String> {
    if let Ok(k) = std::env::var(var)
        && !k.trim().is_empty()
    {
        return Some(k.trim().to_string());
    }
    stored_key(home, var)
}

/// The key kept in this computer's paragma.env.
fn stored_key(home: &Home, var: &str) -> Option<String> {
    let text = std::fs::read_to_string(key_file(home)).ok()?;
    recorded_key(&text, var).filter(|v| !v.is_empty())
}

fn recorded_key(text: &str, var: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (n, v) = l.trim().split_once('=')?;
        (n.trim() == var).then(|| v.trim().trim_matches('"').to_string())
    })
}

fn lock_settings(home: &Home) -> Result<crate::project::files::WriteLock> {
    crate::project::files::WriteLock::take(&home.root.join(".provider-keys"))
}

fn save_key_record(home: &Home, var: &str, value: &str, legacy_import: bool) -> Result<bool> {
    anyhow::ensure!(!value.chars().any(char::is_control), "a key must be a single line");
    let path = key_file(home);
    let old = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let recorded = recorded_key(&old, var);
    // An empty record is an explicit removal, not a missing value to
    // fill from an earlier config copy. Only an explicit key operation
    // may replace an existing record. Serialize migration with that operation.
    if !legacy_import || recorded.is_none() {
        let mut lines: Vec<String> = old
            .lines()
            .filter(|l| l.trim().split_once('=').is_none_or(|(n, _)| n.trim() != var))
            .map(str::to_string)
            .collect();
        if lines.is_empty() {
            lines.push("# Keys of Paragma's autonomous mode on this computer: never synced, never shown.".into());
        }
        lines.push(format!("{var}={value}"));
        crate::project::files::write_private_durable(&path, format!("{}\n", lines.join("\n")).as_bytes())?;
    }
    Ok(!if legacy_import { recorded.as_deref().unwrap_or(value) } else { value }.is_empty())
}

fn migrate_key_locked(home: &Home, var: &str, value: &str) -> Result<()> {
    let present = save_key_record(home, var, value, true)?;
    if let Ok(text) = std::fs::read_to_string(file(home)) {
        let updated = key_indicator(&text, var, present);
        if updated != text {
            crate::project::files::write_private_atomic(&file(home), updated.as_bytes())?;
        }
    }
    Ok(())
}

fn key_indicator(text: &str, var: &str, present: bool) -> String {
    let Some((name, _, _)) = PROVIDERS.iter().find(|(_, _, v)| *v == var) else {
        return text.to_string();
    };
    let mut in_keys = false;
    let shown = if present { SAVED } else { "" };
    text.split_inclusive('\n')
        .map(|line| {
            let t = strip_comment(line).trim();
            if t.starts_with('[') {
                in_keys = t == "[keys]";
            }
            if in_keys && t.split_once('=').is_some_and(|(k, _)| k.trim() == *name) {
                // The value is never written here. Preserve all unrelated
                // lines and the file's newline convention.
                let ending = if line.ends_with("\r\n") {
                    "\r\n"
                } else if line.ends_with('\n') {
                    "\n"
                } else {
                    ""
                };
                format!("{name} = \"{shown}\"{ending}")
            } else {
                line.to_string()
            }
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_only_updates_a_legacy_generated_default() {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home { root: tmp.path().to_owned() };
        let pin = "[autonomy]\nprovider = \"gemini\"\nmodel = \"gemini-decision-1\"";
        assert_eq!(Settings::from_text(pin).0.model, "gemini-decision-1");
        assert_eq!(Settings::from_text(&format!("{pin} # the decision model")).0.model, "auto");
        let saved = Settings::from_text(pin).0.text(&home);
        assert_eq!(Settings::from_text(&saved).0.model, "gemini-decision-1");
    }
}

#[cfg(test)]
mod active_decision_scope {
    use super::*;

    fn set_key(home: &Home, var: &str, value: &str) -> anyhow::Result<()> {
        let _lock = lock_settings(home)?;
        save_key_record(home, var, value, false).map(|_| ())
    }

    #[test]
    fn selecting_a_reviewer_never_implies_a_different_provider() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = Home { root: tmp.path().into() };
        // Merely storing any key for a second service is not an instruction
        // to use it. These are disposable strings, never provider access.
        set_key(&home, "OPENROUTER_API_KEY", "fixture-only")?;
        let a = Settings::load(&home);
        assert_eq!(a.reviewer().provider, a.provider);
        assert_eq!(a.reviewer().model, a.model);
        let review = Settings { review_model: "synthetic-reviewer".into(), ..a.clone() };
        assert_eq!(review.reviewer().provider, a.provider);
        assert_eq!(review.reviewer().model, "synthetic-reviewer");
        assert!(!a.same_decision_policy(&review));
        let permit = Settings { mode: Mode::On, allowed: vec!["writes".into()], ..a.clone() };
        let revoked = Settings { allowed: Vec::new(), ..permit.clone() };
        let cosmetic = Settings { theme: "light".into(), ..permit.clone() };
        assert!(!permit.same_decision_policy(&revoked));
        assert!(permit.same_decision_policy(&cosmetic));
        Ok(())
    }

    #[test]
    fn explicit_key_removal_survives_a_legacy_settings_copy() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = Home { root: tmp.path().into() };
        let legacy = "[autonomy]\nmode = \"off\"\n[keys] # legacy fixture\ngemini = \"fixture-first\"\n";
        std::fs::write(file(&home), legacy)?;
        Settings::load(&home);
        assert!(stored_key(&home, "GEMINI_API_KEY").is_some());
        set_key(&home, "OPENROUTER_API_KEY", "fixture-other")?;
        set_key(&home, "GEMINI_API_KEY", "")?;
        std::fs::write(file(&home), legacy)?;
        for _ in 0..2 {
            Settings::load(&home);
            assert!(stored_key(&home, "GEMINI_API_KEY").is_none());
        }
        let local = std::fs::read_to_string(key_file(&home))?;
        assert_eq!(recorded_key(&local, "GEMINI_API_KEY").as_deref(), Some(""));
        assert!(stored_key(&home, "OPENROUTER_API_KEY").is_some());
        assert!(!std::fs::read_to_string(file(&home))?.contains("fixture-first"));
        set_key(&home, "GEMINI_API_KEY", "fixture-explicit")?;
        assert!(stored_key(&home, "GEMINI_API_KEY").is_some());
        Ok(())
    }

    #[test]
    fn interrupted_key_change_stays_paused_until_sharing_is_explicitly_reset() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = Home { root: tmp.path().into() };
        Settings::edit(&home, Some("fixture-initial"), |s| {
            s.mode = Mode::On;
            s.allowed = vec!["writes".into()];
            Ok(true)
        })?;
        let pending = {
            let _lock = lock_settings(&home)?;
            let mut intended = Settings::load_locked(&home)?;
            intended.allowed = vec!["code".into()];
            // Exercise a reported failure after the private file has been
            // persisted but before the final settings acknowledgement.
            intended.commit_key_edit(&home, None, true, |var| {
                save_key_record(&home, var, "fixture-updated", false)?;
                anyhow::bail!("fixture: interrupted write")
            })
        };
        assert!(pending.unwrap_err().to_string().contains("interrupted write"));
        let (mut paused, _) = Settings::from_text(&std::fs::read_to_string(file(&home))?);
        assert!(paused.binding_pending() && paused.mode == Mode::Off && paused.allowed.is_empty());
        paused.effective_mode("now");
        assert!(paused.mode == Mode::Off && paused.allowed.is_empty());
        let (paused, runtime_key) = Settings::decision_binding(&home)?;
        assert!(paused.binding_pending() && runtime_key.is_none());
        assert!(
            Settings::edit(&home, None, |s| {
                s.notes_split = 42;
                Ok(true)
            })
            .is_err()
        );
        assert!(
            Settings::edit_or_recover(&home, None, true, |s| {
                s.mode = Mode::On;
                s.allowed.push("writes".into());
                Ok(true)
            })
            .is_err()
        );
        Settings::edit_or_recover(&home, None, true, |s| {
            s.mode = Mode::Off;
            s.allowed.clear();
            Ok(true)
        })?;
        let (recovered, _) = Settings::from_text(&std::fs::read_to_string(file(&home))?);
        assert!(!recovered.binding_pending() && recovered.mode == Mode::Off && recovered.allowed.is_empty());
        assert!(stored_key(&home, "GEMINI_API_KEY").is_some());
        Ok(())
    }

    #[test]
    fn a_completed_key_only_edit_preserves_other_config_lines() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = Home { root: tmp.path().into() };
        let config = concat!(
            "# local comments stay\r\n[autonomy]\r\nmode = \"dry\"\r\n[sees]\r\n",
            "code = on\r\n[keys]\r\ngemini = \"\"\r\n# retain final comment",
        );
        std::fs::write(file(&home), config)?;
        Settings::edit(&home, Some("fixture-rotated"), |_| Ok(false))?;
        assert_eq!(std::fs::read_to_string(file(&home))?, config.replace("gemini = \"\"", "gemini = \"saved\""));
        assert!(stored_key(&home, "GEMINI_API_KEY").is_some());
        Ok(())
    }

    #[test]
    fn independent_permission_pane_and_key_edits_keep_the_latest_values() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = Home { root: tmp.path().into() };
        Settings::edit(&home, Some("fixture-entry"), |s| {
            s.mode = Mode::On;
            s.allowed = vec!["writes".into()];
            Ok(true)
        })?;
        // A panel keeps only the intended width, not a full control file
        // to save. Other preferences can be changed while it is open.
        let requested_notes_width = Settings::load(&home).notes_split + 4;
        Settings::edit(&home, None, |s| {
            s.mode = Mode::Dry;
            s.allowed.clear();
            s.home_split = 64;
            Ok(true)
        })?;
        Settings::edit(&home, Some(""), |_| Ok(false))?;
        Settings::edit(&home, None, |s| {
            s.notes_split = requested_notes_width;
            Ok(true)
        })?;
        let (saved, inline_keys) = Settings::from_text(&std::fs::read_to_string(file(&home))?);
        assert!(saved.mode == Mode::Dry && saved.allowed.is_empty());
        assert_eq!((saved.notes_split, saved.home_split), (requested_notes_width, 64));
        assert!(inline_keys.is_empty());
        assert!(stored_key(&home, "GEMINI_API_KEY").is_none());
        let local = std::fs::read_to_string(key_file(&home))?;
        assert_eq!(recorded_key(&local, "GEMINI_API_KEY").as_deref(), Some(""));
        Ok(())
    }
}
