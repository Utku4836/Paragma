//! What memory says that the project may have left behind: a goal or a step
//! about a version that is out, a rule that names a file no longer there,
//! several decisions on one subject. Shown, never changed: the user says
//! what still holds. Compared by release tags and paths, not by words, so
//! it is the same in every language. (Steps matched to commits by meaning
//! was measured and left out: open steps came as close as done ones.)

use super::Piece;
use crate::embed;
use crate::index::Index;
use crate::note::{Kind, Note};
use crate::output::one_line;
use crate::project::plan;
use crate::state::State;
use anyhow::Result;
use std::path::PathBuf;

/// Decisions this close are on one subject (on 162 real ones: 17 pairs,
/// all on one subject).
const ONE_SUBJECT: f32 = 0.70;
/// Longer than this, a decision holds more than what was decided.
pub const LONG: usize = 300;

/// Something to settle.
pub struct Item {
    /// What `pg write --confirm` takes: "goal", "step:12", "r3", "d4,d9".
    pub id: String,
    /// What was looked at: said again once it reads differently.
    key: String,
    pub line: String,
}

impl Item {
    fn new(id: String, text: &str, line: String) -> Item {
        Item { key: format!("kept:{id}:{:016x}", crate::code::parse::hash(text)), id, line }
    }
}

/// The releases of each code folder that has any.
struct Releases(Vec<Vec<crate::code::git::Release>>);

impl Releases {
    fn of(folders: &[PathBuf]) -> Releases {
        Releases(folders.iter().map(|f| crate::code::git::releases(f)).filter(|r| !r.is_empty()).collect())
    }

    /// Whether every folder is at this version or past it: of two folders
    /// with versions of their own, the one behind counts.
    fn past(&self, version: &[u32]) -> bool {
        !self.0.is_empty() && self.0.iter().all(|r| r.iter().any(|r| r.version.as_slice() >= version))
    }

    /// When the version a text names came out: a release of that very name
    /// ("1.2" is 1.2.0, or 1.2.1 when that was the first), so that
    /// "Python 3.12" is not taken for one of the project's.
    fn out_since(&self, version: &[u32]) -> Option<i64> {
        let named: Vec<u32> = version.iter().copied().take_while(|n| *n != u32::MAX).collect();
        if named.len() < 2 || !self.past(version) {
            return None;
        }
        self.0.iter().flatten().filter(|r| r.version.starts_with(&named)).map(|r| r.at).min()
    }

    fn latest(&self) -> &str {
        let newest = self.0.iter().filter_map(|r| r.iter().max_by(|a, b| a.version.cmp(&b.version)));
        newest.min_by(|a, b| a.version.cmp(&b.version)).map_or("", |r| r.name.as_str())
    }
}

/// The versions a text names, wherever they stand in it.
fn versions(text: &str) -> Vec<(String, Vec<u32>)> {
    text.split(|c: char| !c.is_alphanumeric() && c != '.')
        .map(|w| w.trim_matches('.'))
        .filter_map(|w| Some((w.to_string(), plan::version(w)?)))
        .collect()
}

/// The goal, the steps and the rules the code has moved past, without what
/// the user said still holds.
pub fn left_behind(index: &Index, state: &State, note: &Note, folders: &[PathBuf]) -> Result<Vec<Item>> {
    let mut out = Vec::new();
    let releases = Releases::of(folders);
    if !releases.0.is_empty() {
        let goal = plan::goal(note);
        let set = plan::goal_set(note).unwrap_or(0);
        let mut named: Vec<String> = Vec::new();
        for (name, v) in versions(&goal) {
            if !named.contains(&name) && releases.out_since(&v).is_some_and(|at| at > set) {
                named.push(name);
            }
        }
        if !named.is_empty() {
            out.push(Item::new(
                "goal".into(),
                &goal,
                format!("the goal names {}, already released: pg open --goal \"...\"", named.join(", ")),
            ));
        }
        for (i, s) in plan::steps(note).iter().enumerate().filter(|(_, s)| s.open()) {
            if plan::version(&s.text).is_some_and(|v| releases.past(&v)) {
                let n = i + 1;
                out.push(Item::new(
                    format!("step:{n}"),
                    &s.text,
                    format!(
                        "step {n} is for a version already released ({} is out): {} (done: pg steps --done {n}; moved: pg steps --edit {n} \"...\")",
                        releases.latest(),
                        one_line(&s.text, 60)
                    ),
                ));
            }
        }
    }
    for rule in index.pieces_of(Kind::Rule)? {
        let gone = crate::project::skills::gone(&rule.text, folders);
        if !gone.is_empty() {
            let line = format!(
                "{} names {}, not in the code now: pg write --rule \"...\" --supersedes {}",
                rule.id,
                gone.join(", "),
                rule.id
            );
            out.push(Item::new(rule.id.clone(), &rule.text, line));
        }
    }
    out.retain(|i| state.get(&i.key).is_none());
    Ok(out)
}

/// Decisions that name only versions that have come out since they were
/// made: where they planned those, they are history by now.
pub fn planned(index: &Index, state: &State, folders: &[PathBuf]) -> Result<Vec<Item>> {
    let releases = Releases::of(folders);
    if releases.0.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for p in index.pieces_of(Kind::Decision)? {
        let text = super::plain(Kind::Decision, &p.text);
        let made = index.props_at(&p.path)["date"].as_str().and_then(crate::output::parse_date);
        let (Some(made), named) = (made, versions(&text)) else { continue };
        if named.is_empty() || !named.iter().all(|(_, v)| releases.out_since(v).is_some_and(|at| at >= made)) {
            continue;
        }
        if out.iter().any(|i: &Item| i.id == p.id) {
            continue;
        }
        out.push(Item::new(p.id.clone(), &p.text, format!("{} {}", p.id, one_line(&text, 90))));
    }
    out.sort_by_key(|i| std::cmp::Reverse(number(&i.id)));
    out.retain(|i| state.get(&i.key).is_none());
    Ok(out)
}

fn number(id: &str) -> u64 {
    id.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0)
}

/// Decisions that hold now and are on one subject: the newest, with the
/// ones close to it. One that says what holds can replace them all.
pub fn one_subject(index: &Index, state: &State) -> Result<Vec<Item>> {
    let mut left: Vec<(Piece, Vec<f32>)> =
        index.pieces_said(Kind::Decision)?.into_iter().filter(|(_, v)| !v.is_empty()).collect();
    left.sort_by_key(|(p, _)| std::cmp::Reverse(number(&p.id)));
    let mut out = Vec::new();
    while !left.is_empty() {
        let (newest, said) = left.remove(0);
        let (close, rest): (Vec<_>, Vec<_>) =
            left.into_iter().partition(|(p, v)| p.id != newest.id && embed::similarity(&said, v) >= ONE_SUBJECT);
        left = rest;
        if close.is_empty() {
            continue;
        }
        let group: Vec<&Piece> = std::iter::once(&newest).chain(close.iter().map(|(p, _)| p)).collect();
        let ids: Vec<&str> = group.iter().map(|p| p.id.as_str()).collect();
        let said: Vec<String> = group
            .iter()
            .map(|p| format!("{} {}", p.id, one_line(&super::plain(Kind::Decision, &p.text), 60)))
            .collect();
        let line = format!(
            "one subject: {}. One that holds now: pg write --decision \"...\" --supersedes {}",
            said.join(" | "),
            ids.join(",")
        );
        let texts: String = group.iter().map(|p| p.text.as_str()).collect();
        out.push(Item::new(ids.join(","), &texts, line));
    }
    out.retain(|i| state.get(&i.key).is_none());
    Ok(out)
}

/// Decisions longer than one, by id.
pub fn long(index: &Index) -> Result<Vec<String>> {
    let mut out: Vec<String> = index
        .pieces_of(Kind::Decision)?
        .into_iter()
        .filter(|p| super::plain(Kind::Decision, &p.text).chars().count() > LONG)
        .map(|p| p.id)
        .collect();
    out.sort_by_key(|id| std::cmp::Reverse(number(id)));
    out.dedup();
    Ok(out)
}

/// The user said it still holds: not asked again while it reads the same.
pub fn keep(state: &State, item: &Item) -> Result<()> {
    state.set(&item.key, "1")
}
