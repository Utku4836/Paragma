//! Paragma's settings: `~/.paragma/config.toml`, every setting in one file
//! with what it does. pg reads it on every run; the pg screen writes it, and
//! people may. A value pg cannot read is left out and named by pg doctor.

use crate::project::Home;
use crate::project::files::write_private_atomic;
use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;

/// How the pg screen picks its colours.
const THEMES: &[&str] = &["auto", "dark", "light"];
const ICONS: &[&str] = &["auto", "nerd", "plain"];
/// How much memory gives unasked, through the hooks.
pub const MODES: &[&str] = &["normal", "economical", "manual"];

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// The pg screen's colours: auto, dark or light.
    pub theme: String,
    /// The pg screen's icons: auto, nerd (a Nerd Font's) or plain.
    pub icons: String,
    /// Notes: the tree's share of the width, in percent, set by dragging the
    /// edge between it and the note.
    pub notes_split: u16,
    /// What the hooks give: normal, economical (less of it) or manual
    /// (nothing: the agent asks).
    pub mode: String,
    /// Whether you see a line naming the notes the hooks gave.
    pub show_given: bool,
    /// Whether project skills are copied where the agents look for them.
    pub skill_copies: bool,
    /// Whether agents get what personal memory has for the moment.
    pub personal: bool,
    /// Who weighs the notes near a message besides the local search: off or
    /// a provider (advisor.rs).
    pub advisor: String,
    /// The provider's model that does it; empty: not chosen yet.
    pub advisor_model: String,
    /// Days the trash keeps what a change overwrote or removed.
    pub trash_days: u32,
    /// MB the trash keeps at most.
    pub trash_mb: u32,
    /// Lines of config.toml pg could not read (pg doctor shows them).
    pub problems: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: "auto".into(),
            icons: "auto".into(),
            notes_split: 34,
            mode: "normal".into(),
            show_given: true,
            skill_copies: true,
            personal: true,
            advisor: "off".into(),
            advisor_model: String::new(),
            trash_days: 30,
            trash_mb: 200,
            problems: Vec::new(),
        }
    }
}

/// A setting as it stands: "memory.mode", its value and what it does.
pub struct Setting {
    pub key: String,
    pub value: String,
    pub about: &'static str,
    /// Written without quotes.
    number: bool,
}

fn file(home: &Home) -> PathBuf {
    home.root.join("config.toml")
}

impl Settings {
    pub fn load(home: &Home) -> Settings {
        match std::fs::read_to_string(file(home)) {
            Ok(text) => Settings::from_text(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => Settings { problems: vec![format!("the file: {e}")], ..Settings::default() },
        }
    }

    /// Whether the file says anything of a setting ("memory.personal").
    pub fn says(home: &Home, key: &str) -> bool {
        std::fs::read_to_string(file(home)).is_ok_and(|t| parse(&t).0.contains_key(key))
    }

    /// Changes the settings as they are on disk now. Other pg wait
    /// meanwhile, so two changes at once are both kept.
    pub fn edit(home: &Home, change: impl FnOnce(&mut Settings)) -> Result<Settings> {
        crate::safe::create_dir(&home.root)?;
        let lock = crate::safe::lock_file(&home.root.join("config.lock"))?;
        lock.lock()?;
        let mut settings = Settings::load(home);
        change(&mut settings);
        write_private_atomic(&file(home), settings.text().as_bytes())?;
        Ok(settings)
    }

    /// Takes out of config.toml what this pg has no setting for: sections of
    /// features that are gone. A file with a key an older pg kept in it is
    /// left alone.
    pub fn drop_unknown(home: &Home) {
        let Ok(text) = std::fs::read_to_string(file(home)) else { return };
        let (values, _) = parse(&text);
        let known: Vec<String> = Settings::default().all().into_iter().map(|s| s.key).collect();
        let a_key = |k: &str, v: &str| k.starts_with("keys.") && !matches!(v, "" | "saved");
        if values.iter().any(|(k, v)| a_key(k, v)) || values.keys().all(|k| known.contains(k)) {
            return;
        }
        let _ = Settings::edit(home, |_| {});
    }

    fn from_text(text: &str) -> Settings {
        let (values, mut problems) = parse(text);
        let default = Settings::default();
        let mut one_of = |key: &str, allowed: &[&str], default: &str| match values.get(key) {
            None => default.to_string(),
            Some(v) if allowed.contains(&v.as_str()) => v.clone(),
            Some(v) => {
                problems.push(format!("{key} = {v}: {}; the default is used", allowed.join(", ")));
                default.to_string()
            }
        };
        let theme = one_of("screen.theme", THEMES, &default.theme);
        let icons = one_of("screen.icons", ICONS, &default.icons);
        let mode = one_of("memory.mode", MODES, &default.mode);
        let show_given = one_of("memory.show", &["on", "off"], "on") == "on";
        let skill_copies = one_of("memory.skills", &["on", "off"], "on") == "on";
        let personal = one_of("memory.personal", &["on", "off"], "on") == "on";
        let advisor = one_of("memory.advisor", crate::advisor::CHOICES, "off");
        let advisor_model = match values.get("memory.advisor_model") {
            Some(v) if v.is_empty() || crate::advisor::is_a_name(v) => v.clone(),
            None => String::new(),
            Some(v) => {
                problems.push(format!("memory.advisor_model = {v}: not a model's name; the default is used"));
                String::new()
            }
        };
        let mut whole = |key: &str, default: u32| match values.get(key).map(|v| (v, v.parse::<u32>())) {
            None => default,
            Some((_, Ok(n))) if (1..=100_000).contains(&n) => n,
            Some((v, _)) => {
                problems.push(format!("{key} = {v}: a whole number from 1 to 100000; the default is used"));
                default
            }
        };
        let trash_days = whole("memory.trash_days", default.trash_days);
        let trash_mb = whole("memory.trash_mb", default.trash_mb);
        let split = "screen.notes_split";
        let notes_split = match values.get(split).map(|v| (v, v.parse::<u16>())) {
            None => default.notes_split,
            Some((_, Ok(n))) if (20..=80).contains(&n) => n,
            Some((v, _)) => {
                problems.push(format!("{split} = {v}: a share of the width from 20 to 80; the default is used"));
                default.notes_split
            }
        };
        Settings {
            theme,
            icons,
            notes_split,
            mode,
            show_given,
            skill_copies,
            personal,
            advisor,
            advisor_model,
            trash_days,
            trash_mb,
            problems,
        }
    }

    /// Every setting, in the order config.toml has them.
    pub fn all(&self) -> Vec<Setting> {
        let on = |b: bool| if b { "on" } else { "off" }.to_string();
        let one = |key: &str, value: String, about| Setting { key: key.into(), value, about, number: false };
        vec![
            one("screen.theme", self.theme.clone(), "auto (the terminal's background) | dark | light: the colours"),
            one(
                "screen.icons",
                self.icons.clone(),
                "auto (nerd where the terminal is known to show them) | nerd | plain",
            ),
            Setting {
                number: true,
                ..one(
                    "screen.notes_split",
                    self.notes_split.to_string(),
                    "Notes: the tree's share of the width in percent (drag the edge)",
                )
            },
            one(
                "memory.mode",
                self.mode.clone(),
                "normal | economical (shorter, fewer notes) | manual (only when asked): what hooks give",
            ),
            one(
                "memory.show",
                on(self.show_given),
                "on | off: a line for you naming the notes the hooks gave (Claude Code, Codex)",
            ),
            one(
                "memory.skills",
                on(self.skill_copies),
                "on | off: project skills copied where agents look (.claude/skills, .agents/skills)",
            ),
            one(
                "memory.personal",
                on(self.personal),
                "on | off: agents get your own notes when they matter (Memory tab)",
            ),
            one(
                "memory.advisor",
                self.advisor.clone(),
                "off | google | openrouter | jev | openai: a decision model weighs the notes near your message (your message and up to ten notes go to that provider; needs its key in the project)",
            ),
            one(
                "memory.advisor_model",
                self.advisor_model.clone(),
                "the decision model that does it, one your key offers (Settings tab: Advisor)",
            ),
            Setting {
                number: true,
                ..one(
                    "memory.trash_days",
                    self.trash_days.to_string(),
                    "days the trash keeps what was overwritten or removed (pg trash)",
                )
            },
            Setting {
                number: true,
                ..one("memory.trash_mb", self.trash_mb.to_string(), "MB the trash keeps at most, the newest always")
            },
        ]
    }

    /// Sets each key to a value, or back to the default ("default"): all of
    /// them or, when one cannot be, none.
    pub fn set(home: &Home, changes: &[(String, String)]) -> Result<()> {
        let mut all = Settings::load(home).all();
        let default = Settings::default().all();
        for (key, value) in changes {
            let Some(i) = all.iter().position(|s| s.key == *key) else {
                let known: Vec<&str> = all.iter().map(|s| s.key.as_str()).collect();
                anyhow::bail!("no setting {key:?} (settings: {})", known.join(", "));
            };
            all[i].value = if value == "default" { default[i].value.clone() } else { value.clone() };
        }
        let wanted = Settings::from_text(&text_of(&all));
        if let Some(problem) = wanted.problems.first() {
            anyhow::bail!("{}; nothing was changed", problem.trim_end_matches("; the default is used"));
        }
        Settings::edit(home, |s| *s = wanted).map(drop)
    }

    /// config.toml as pg writes it: every setting with what it does.
    fn text(&self) -> String {
        text_of(&self.all())
    }
}

fn text_of(all: &[Setting]) -> String {
    let mut t = String::from(
        "# Paragma's settings. pg reads this file on every run; the pg screen and\n\
         # pg setup --set write it. Change a value and save: it holds from the next pg\n\
         # command. A value pg cannot read is left out (pg doctor names it).\n",
    );
    let mut section = "";
    for s in all {
        let (of, key) = s.key.split_once('.').unwrap_or(("", &s.key));
        if of != section {
            t.push_str(&format!("\n[{of}]\n"));
            section = of;
        }
        let value = if s.number { s.value.clone() } else { format!("\"{}\"", s.value) };
        t.push_str(&format!("{:<29} # {}\n", format!("{key} = {value}"), s.about));
    }
    t
}

/// `section.name` → the value as written (quotes taken off), with the lines
/// pg could not read. What an older pg kept here and this one does not know
/// is passed over.
fn parse(text: &str) -> (HashMap<String, String>, Vec<String>) {
    let mut out = HashMap::new();
    let mut bad = Vec::new();
    let mut section = String::new();
    for (i, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim();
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
            // (a line of [keys], where an older pg kept a key, is not repeated)
            _ if section == "keys" => bad.push(format!("line {}", i + 1)),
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

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../unit/src/settings.rs"]
mod tests;
