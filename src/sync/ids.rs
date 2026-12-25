//! Two computers that write without hearing each other give the same number
//! to two records. The one that hears of it first, before its own were sent,
//! gives its new records other numbers, also where its new text names them.

use super::join::renamed;
use crate::note::split_props;
use crate::project::files::write_atomic;
use anyhow::Result;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// A note of this computer the others have not seen as it is.
pub struct Mine {
    pub rel: String,
    /// The text they have; None: the note is new.
    pub base: Option<String>,
}

/// The id a note's file gives. Not one for an archived note or the copy a
/// conflict left, which have the number of the note they are of.
pub fn id_of(rel: &str, text: &str) -> Option<String> {
    let of_another = rel.contains("/.archive/") || rel.contains(".conflict");
    if of_another || !rel.ends_with(".md") {
        return None;
    }
    split_props(text).0.text("id").map(str::to_string).filter(|id| number(id).is_some())
}

fn number(id: &str) -> Option<(char, u64)> {
    let kind = id.chars().next()?;
    // (every project's own note is p1)
    (kind != 'p').then_some((kind, id.get(kind.len_utf8()..)?.parse().ok()?))
}

fn project(rel: &str) -> &str {
    rel.split('/').next().unwrap_or("")
}

/// Gives this computer's new notes numbers `theirs` (new notes of the other
/// computers: file and id) do not have. `known`: ids both sides had before,
/// so that a note that was moved keeps its own. What was exchanged:
/// "shop: d4 is now d6".
pub fn make_room(
    projects: &Path,
    mine: &[Mine],
    theirs: &[(String, String)],
    known: &HashSet<(String, String)>,
) -> Result<Vec<String>> {
    let mut taken: BTreeMap<&str, Vec<&(String, String)>> = BTreeMap::new();
    for t in theirs {
        taken.entry(project(&t.0)).or_default().push(t);
    }
    let mut said = Vec::new();
    for (name, theirs) in taken {
        let ours: Vec<&Mine> = mine.iter().filter(|m| project(&m.rel) == name).collect();
        let read = |rel: &str| super::fsx::read_optional(projects.join(rel)).map(|b| String::from_utf8(b?).ok());
        let mut clashing = Vec::new();
        for m in ours.iter().filter(|m| m.base.is_none()) {
            let Some(id) = read(&m.rel)?.and_then(|t| id_of(&m.rel, &t)) else { continue };
            if theirs.iter().any(|(rel, x)| *x == id && *rel != m.rel)
                && !known.contains(&(name.to_string(), id.clone()))
            {
                clashing.push((m.rel.clone(), id));
            }
        }
        if clashing.is_empty() {
            continue;
        }
        let dir = projects.join(name);
        let _lock = crate::project::files::WriteLock::take(&dir.join(".pg"))?;
        let mut last: BTreeMap<char, u64> = BTreeMap::new();
        let mut see = |id: &str| {
            if let Some((kind, n)) = number(id) {
                let l = last.entry(kind).or_default();
                *l = n.max(*l);
            }
        };
        theirs.iter().for_each(|(_, id)| see(id));
        known.iter().filter(|(p, _)| p == name).for_each(|(_, id)| see(id));
        let archive = dir.join(".archive");
        for (dir, file) in
            [&dir, &archive].into_iter().flat_map(|d| crate::project::scan::notes(d).into_iter().map(move |f| (d, f)))
        {
            if let Ok(text) = std::fs::read_to_string(dir.join(&file.rel))
                && let Some(id) = split_props(&text).0.text("id")
            {
                see(id);
            }
        }
        let mut new: Vec<(String, String)> = Vec::new();
        for (_, id) in &clashing {
            if let Some((kind, _)) = number(id) {
                let l = last.entry(kind).or_default();
                *l += 1;
                new.push((id.clone(), format!("{kind}{l}")));
            }
        }
        exchange(projects, &ours, &new)?;
        said.extend(new.into_iter().map(|(from, to)| format!("{name}: {from} is now {to}")));
    }
    Ok(said)
}

/// Whether this is a project's rules file.
pub fn is_rules(rel: &str) -> bool {
    rel.split_once('/').is_some_and(|(_, f)| f == crate::record::RULES_FILE)
}

/// The names a project had before, as its note tells them.
pub fn names_before(project_note: &str) -> Vec<String> {
    split_props(project_note).0.list(crate::cli::mv::RENAMED_FROM)
}

/// Another computer calls a project `name` now, and its note says what it
/// was called: the project of that name here is renamed too, when it is
/// `gone` there. The old name.
pub fn follow_rename(
    home: &crate::project::Home,
    name: &str,
    project_note: &str,
    gone: impl Fn(&str) -> bool,
) -> Result<Option<String>> {
    if home.project(name).is_some() || crate::project::check_name(name).is_err() {
        return Ok(None);
    }
    for old in names_before(project_note).iter().rev().filter(|old| *old != name) {
        if gone(old)
            && let Some(p) = home.project(old)
        {
            crate::cli::mv::rename_everywhere(home, &p, name)?;
            return Ok(Some(old.clone()));
        }
    }
    Ok(None)
}

/// Rules written here since the last sync that leave their numbers to the
/// rules `theirs` (the other computers' rules file) gave them to: here and
/// where this computer's new text names them.
pub fn make_room_for_rules(projects: &Path, mine: &[Mine], rel: &str, theirs: &str) -> Result<Vec<String>> {
    let Some(rules) = mine.iter().find(|m| m.rel == rel) else { return Ok(Vec::new()) };
    let Some(here) = super::fsx::read_optional(projects.join(rel))?.and_then(|b| String::from_utf8(b).ok()) else {
        return Ok(Vec::new());
    };
    let new = super::join::rules_to_move(rules.base.as_deref(), &here, theirs);
    if new.is_empty() {
        return Ok(Vec::new());
    }
    let name = project(rel);
    let ours: Vec<&Mine> = mine.iter().filter(|m| project(&m.rel) == name).collect();
    let _lock = crate::project::files::WriteLock::take(&projects.join(name).join(".pg"))?;
    exchange(projects, &ours, &new)?;
    Ok(new.into_iter().map(|(from, to)| format!("{name}: {from} is now {to}")).collect())
}

/// Exchanges ids in the text of these notes the others have not seen: a line
/// both sides had names what it named then.
fn exchange(projects: &Path, ours: &[&Mine], new: &[(String, String)]) -> Result<()> {
    for m in ours {
        let Some(text) = super::fsx::read_optional(projects.join(&m.rel))?.and_then(|b| String::from_utf8(b).ok())
        else {
            continue;
        };
        let old: HashSet<&str> = m.base.as_deref().map(|b| b.lines().collect()).unwrap_or_default();
        let now: String = text
            .split_inclusive('\n')
            .map(|l| {
                if old.contains(l.trim_end_matches(['\r', '\n'])) {
                    return l.to_string();
                }
                // (in one step each: a new number may be another's old one)
                let mark = |i: usize| format!("\u{1}{i}\u{1}");
                let marked =
                    new.iter().enumerate().fold(l.to_string(), |l, (i, (from, _))| renamed(&l, from, &mark(i)));
                new.iter().enumerate().fold(marked, |l, (i, (_, to))| l.replace(&mark(i), to))
            })
            .collect();
        if now != text {
            write_atomic(&projects.join(&m.rel), now.as_bytes())?;
        }
    }
    Ok(())
}

/// Numbers a memory has twice from before syncs told them apart: the record
/// written first keeps its number, the other gets the next free one. What
/// was exchanged, with the note it is in.
pub fn repair(dir: &Path) -> Result<Vec<String>> {
    let mut held: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new(); // id: (date, file)
    let mut last: BTreeMap<char, u64> = BTreeMap::new();
    let mut see = |id: &str| {
        if let Some((kind, n)) = number(id) {
            let l = last.entry(kind).or_default();
            *l = n.max(*l);
        }
    };
    for file in crate::project::scan::notes(&dir.join(".archive")) {
        if let Ok(text) = std::fs::read_to_string(dir.join(".archive").join(&file.rel)) {
            split_props(&text).0.text("id").into_iter().for_each(&mut see);
        }
    }
    for file in crate::project::scan::notes(dir) {
        let Ok(text) = std::fs::read_to_string(dir.join(&file.rel)) else { continue };
        if let Some(id) = id_of(&file.rel, &text) {
            see(&id);
            let date = split_props(&text).0.text("date").unwrap_or("9").to_string();
            held.entry(id).or_default().push((date, file.rel));
        }
    }
    let rules = dir.join(crate::record::RULES_FILE);
    let text = std::fs::read_to_string(&rules).unwrap_or_default();
    text.lines().filter_map(crate::note::rule_line).for_each(|(id, _)| see(id));
    let mut next = |id: &str| -> Option<String> {
        let (kind, _) = number(id)?;
        let l = last.entry(kind).or_default();
        *l += 1;
        Some(format!("{kind}{l}"))
    };
    let mut said = Vec::new();
    for (id, mut files) in held.into_iter().filter(|(_, f)| f.len() > 1) {
        files.sort();
        for (_, rel) in files.into_iter().skip(1) {
            let Some(new) = next(&id) else { continue };
            let path = dir.join(&rel);
            let text = std::fs::read_to_string(&path)?;
            write_atomic(&path, text.replacen(&format!("\nid: {id}\n"), &format!("\nid: {new}\n"), 1).as_bytes())?;
            said.push(format!("{id} was given twice: {} is now {new}", rel.trim_end_matches(".md")));
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = String::new();
    let mut changed = false;
    for line in text.lines() {
        match crate::note::rule_line(line) {
            Some((id, rule)) if !seen.insert(id.to_string()) => {
                let Some(new) = next(id) else { continue };
                out.push_str(&line.replacen(id, &new, 1));
                said.push(format!("{id} was given twice: \"{}\" is now {new}", crate::output::one_line(rule, 60)));
                changed = true;
            }
            _ => out.push_str(line),
        }
        out.push('\n');
    }
    if changed {
        write_atomic(&rules, out.as_bytes())?;
    }
    Ok(said)
}
