//! What personal memory has for the moment: a card at the start of every
//! conversation, a note close to a message, a rule right before the action
//! it is about, and what waits for the owner's word. Read on this computer
//! only. A note says when it matters by its tags: "before commit" (the
//! word a command holds), "must" (that action stops once until it is read).

use super::{Label, Origin, Personal, Preference};
use crate::embed;
use crate::output::{flat, one_line};
use crate::project::Home;
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashSet;

/// The categories a new personal memory starts with; the owner renames
/// them, the agent adds below them ("Preferences/Writing").
pub const CATEGORIES: &[&str] = &["About me", "Preferences", "Rules", "Open topics", "Observations"];
/// Notes in this category (and below it) are never given unasked.
pub const PRIVATE: &str = "Private";
pub const BEFORE: &str = "before ";
pub const MUST: &str = "must";
pub const ASK: &str = "ask first";
/// A note this close to the message is worth giving.
const SPEAK: f32 = 0.42;
/// ... and this close, when personal memory itself was asked.
pub const ASKED: f32 = 0.30;
/// Personal notes named beside the results of a project's search.
const BESIDE: usize = 2;
/// Two notes this close say the same.
pub const SAME: f32 = 0.88;
/// ... or are on the same subject: worth a look before a second one is kept.
pub const SUBJECT: f32 = 0.60;
/// Characters of a note: a wish cut short is not followed.
const LINE: usize = 400;
/// A guess older than this is asked about.
const GUESS_DAYS: i64 = 14;

/// Vectors by the digest of their text, for this computer; no text in it.
fn vectors(home: &Home, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    let path = home.root.join("user-vectors.db");
    let db = Connection::open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    db.busy_timeout(std::time::Duration::from_millis(500))?;
    db.execute_batch(embed::store::SCHEMA)?;
    embed::store::vectors(&db, texts)
}

/// The notes an agent may get without asking.
fn open_ones(p: &Personal) -> impl Iterator<Item = &Preference> {
    p.records.iter().filter(|r| !r.category.split('/').next().unwrap_or("").eq_ignore_ascii_case(PRIVATE))
}

fn said(r: &Preference) -> String {
    match &r.title {
        Some(t) if !r.text.contains(t.as_str()) => format!("{t}. {}", r.text),
        _ => r.text.clone(),
    }
}

/// How the user would bring a note up (`--asked`), a line each.
pub fn questions(r: &Preference) -> impl Iterator<Item = &str> {
    r.example.iter().flat_map(|e| e.lines()).map(str::trim).filter(|l| !l.is_empty())
}

/// How close each note is to a text, closest first.
pub fn near<'a>(home: &Home, p: &'a Personal, text: &str) -> Result<Vec<(f32, &'a Preference)>> {
    if p.records.is_empty() || text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mine = embed::ask(text);
    // each by what it says and by how the user would bring it up
    let (mut of, mut texts) = (Vec::new(), Vec::new());
    for (i, r) in p.records.iter().enumerate() {
        for t in std::iter::once(said(r)).chain(questions(r).map(str::to_string)) {
            of.push(i);
            texts.push(t);
        }
    }
    let mut best = vec![f32::MIN; p.records.len()];
    for (i, v) in of.into_iter().zip(&vectors(home, &texts)?) {
        best[i] = best[i].max(embed::similarity(&mine, v));
    }
    let mut out: Vec<_> = best.into_iter().zip(&p.records).collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    Ok(out)
}

/// The notes a search of a project's memory is also about, as lines.
pub fn asked(home: &Home, query: &str) -> Result<Vec<String>> {
    let p = Personal::load(home)?;
    Ok(near(home, &p, query)?
        .into_iter()
        .take_while(|(close, _)| *close >= SPEAK)
        .filter(|(_, r)| open_ones(&p).any(|o| o.id == r.id))
        .take(BESIDE)
        .map(|(_, r)| line(r))
        .collect())
}

pub fn has(r: &Preference, tag: &str) -> bool {
    r.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
}

/// "- p3 (preference): Short answers." A guess is named as one.
pub fn line(r: &Preference) -> String {
    let guess = if r.origin == Origin::Inferred { ", an agent's guess, not the user's word" } else { "" };
    format!("- p{} ({}{guess}): {}", r.id, r.category, flat(&said(r), LINE))
}

/// The note closest to a message, when close enough and not told yet.
pub fn for_message(home: &Home, told: &HashSet<String>, message: &str) -> Result<Option<(String, String, f32)>> {
    let p = Personal::load(home)?;
    let found = near(home, &p, message)?
        .into_iter()
        .take_while(|(close, _)| *close >= SPEAK)
        .filter(|(_, r)| open_ones(&p).any(|o| o.id == r.id))
        .find(|(_, r)| !told.contains(&format!("p{}", r.id)));
    Ok(found.map(|(close, r)| (format!("p{}", r.id), line(r), close)))
}

/// What a rule for a command does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Force {
    /// It is said beside the command.
    Say,
    /// The command stops once, until the rule is read.
    Stop,
    /// The command waits for the owner's word.
    Ask,
}

/// When agents get a note without asking for it, in a few words.
pub fn when(r: &Preference, settings: &crate::settings::Settings) -> String {
    let private = r.category.split('/').next().unwrap_or("").eq_ignore_ascii_case(PRIVATE);
    let commands: Vec<&str> = r.tags.iter().filter_map(|t| t.strip_prefix(BEFORE)).collect();
    let stops = has(r, MUST) || has(r, ASK);
    let manual = settings.mode == "manual";
    if private || !settings.personal {
        let why = if private { "private" } else { "personal memory is off in Settings" };
        return format!("only when asked for ({why})");
    }
    if r.origin == Origin::Inferred {
        return match manual {
            true => "only when asked for (manual mode)".into(),
            false => "with a message close to it, named as an agent's guess".into(),
        };
    }
    if !commands.is_empty() && (stops || !manual) {
        let does = match (has(r, ASK), has(r, MUST)) {
            (true, _) => ", which waits for your answer",
            (_, true) => ", which stops once",
            _ => "",
        };
        return format!("right before {}{does}", commands.join(", "));
    }
    match manual {
        true => "only when asked for (manual mode)".into(),
        false => "when a conversation starts, and with a message close to it".into(),
    }
}

/// The owner's rule for a command that is about to run.
pub struct Ruled {
    pub id: String,
    pub line: String,
    /// The command it is for, as the owner named it.
    pub command: String,
    pub force: Force,
}

/// The notes to read before a command: tagged "before git push", one of
/// what the line runs being that (shell.rs).
pub fn before(home: &Home, line_run: &str, here: &std::path::Path) -> Result<Vec<Ruled>> {
    let p = Personal::load(home)?;
    let rules: Vec<(&Preference, &str)> = open_ones(&p)
        .filter(|r| r.origin == Origin::Stated)
        .flat_map(|r| r.tags.iter().filter_map(move |t| Some((r, t.strip_prefix(BEFORE)?))))
        .collect();
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let commands = crate::shell::placed(line_run, here);
    let mut out: Vec<Ruled> = Vec::new();
    for (r, command) in rules {
        let id = format!("p{}", r.id);
        if out.iter().any(|o| o.id == id)
            || !commands.iter().any(|(at, c)| crate::shell::is(c, command, &crate::shell::git_folder(c, at)))
        {
            continue;
        }
        let force = match (has(r, ASK), has(r, MUST)) {
            (true, _) => Force::Ask,
            (_, true) => Force::Stop,
            _ => Force::Say,
        };
        out.push(Ruled { id, line: line(r), command: command.to_string(), force });
    }
    Ok(out)
}

/// The owner in a few lines, for the start of a conversation: rules, what
/// they prefer, who they are, then open topics, the newest first in each;
/// a rule that comes right before its command anyway goes last. Measured on
/// ten facts: a message seldom resembles the preference it calls for
/// ("install a recorder", "official packages first"), so what fits is
/// given here, and the rest is named by its subject. Guesses are not in it.
pub fn card(home: &Home, tokens: usize) -> Result<Vec<String>> {
    let p = Personal::load(home)?;
    let place = |r: &Preference| {
        let top = r.category.split('/').next().unwrap_or("");
        if r.tags.iter().any(|t| t.starts_with(BEFORE)) {
            return 5;
        }
        match CATEGORIES.iter().position(|c| c.eq_ignore_ascii_case(top)) {
            _ if has(r, MUST) || has(r, ASK) => 0,
            Some(2) => 1,
            Some(0) => 3,
            Some(3) => 4,
            _ => 2,
        }
    };
    let mut known: Vec<&Preference> = open_ones(&p).filter(|r| r.origin == Origin::Stated).collect();
    known.sort_by_key(|r| (place(r), std::cmp::Reverse((r.updated, r.id))));
    let mut left = tokens;
    let mut take: Vec<&Preference> = Vec::new();
    // one open topic keeps a place: it is what the owner may ask about
    let topic = known.iter().find(|r| place(r) == 4);
    if let Some(t) = topic {
        left = left.saturating_sub(crate::output::tokens(&line(t)));
    }
    for r in &known {
        let first = topic.is_some_and(|t| t.id == r.id);
        let cost = if first { 0 } else { crate::output::tokens(&line(r)) };
        if cost <= left {
            left -= cost;
            take.push(r);
        }
    }
    let mut out: Vec<String> = take.iter().map(|r| line(r)).collect();
    let rest = known.iter().filter(|r| !take.iter().any(|t| t.id == r.id));
    let mut subjects: Vec<(&str, usize)> = Vec::new();
    for r in rest {
        match subjects.iter_mut().find(|s| s.0 == r.category) {
            Some(s) => s.1 += 1,
            None => subjects.push((&r.category, 1)),
        }
    }
    if !subjects.is_empty() {
        let named: Vec<String> = subjects.iter().map(|(c, n)| format!("{c} ({n})")).collect();
        out.push(format!("more, before work it may concern: pg ls --user \"<category>\": {}", named.join(", ")));
    }
    Ok(out)
}

/// What could be tidier: guesses waiting for the owner's word, notes that
/// say the same. Nothing changes by itself.
pub fn upkeep(home: &Home, now: i64) -> Result<Vec<String>> {
    let p = Personal::load(home)?;
    let mut out = Vec::new();
    for r in p.records.iter().filter(|r| r.origin == Origin::Inferred && now - r.updated > GUESS_DAYS * 86_400) {
        out.push(format!(
            "p{} is a guess: {} (right: pg write --confirm p{}; wrong: pg rm --user p{})",
            r.id,
            one_line(&said(r), 100),
            r.id,
            r.id
        ));
    }
    let all = vectors(home, &p.records.iter().map(said).collect::<Vec<_>>())?;
    for (i, a) in p.records.iter().enumerate() {
        for (j, b) in p.records.iter().enumerate().skip(i + 1) {
            if embed::similarity(&all[i], &all[j]) >= SAME {
                out.push(format!("p{} and p{} say the same: keep one (pg rm --user p{})", a.id, b.id, a.id));
            }
        }
    }
    Ok(out)
}

/// The tags of a note, made when they are new.
pub fn tags(p: &mut Personal, before: Option<&str>, force: Force) -> Result<Vec<String>> {
    let mut wanted: Vec<String> = Vec::new();
    for word in before.unwrap_or("").split(',').map(str::trim).filter(|w| !w.is_empty()) {
        wanted.push(format!("{BEFORE}{}", word.to_lowercase()));
    }
    match force {
        Force::Say => {}
        Force::Stop => wanted.push(MUST.into()),
        Force::Ask => wanted.push(ASK.into()),
    }
    for t in &wanted {
        if p.resolve(Label::Tag, t).is_err() {
            p.add_label(Label::Tag, t)?;
        }
    }
    p.tags_for(&wanted)
}
