//! Upkeep of the project's folders and notes, by the decision model and
//! code together, never writing text of its own: what is moved, merged,
//! split or renamed keeps its words; names come from the notes' own words.
//! Every action goes through the gate (gate.rs) and `pg undo` takes it
//! back. Once a day, with the tidying (jobs.rs), a little each time:
//!
//! - a folder grown past `BIG` notes: a group of notes on one subject moved
//!   to a folder of its own, named after the words their titles share;
//! - a folder with one note: the note to the folder it belongs in;
//! - a note whose every word another note already says: archived ("merged
//!   by containment"), nothing lost;
//! - a note holding separate subjects under its headings: split at them;
//! - a badly named note (note-2, misc): renamed after its own heading;
//! - a skill another skill already holds: archived;
//! - a [[link]] to a note that was moved: pointed to its new place;
//! - with the agent: notes that say nearly the same but neither holds the
//!   other need writing; the agent gets one such task at `pg finish`, and
//!   pg checks the result.

use super::gate::Proposal;
use super::{Tend, act, questions as q};
use crate::index::Index;
use crate::note::{Kind, Note};
use crate::output::{clip, flat, now};
use anyhow::Result;
use serde_json::json;

/// A folder with more notes than this is split when a subject in it is clear.
pub const BIG: usize = 30;

/// Folders the upkeep leaves alone: records, skills, the archive, the inbox.
fn special(t: &Tend, folder: &str) -> bool {
    folder.starts_with('.')
        || matches!(folder, "decisions" | "errors" | "inbox" | "tried")
        || folder == crate::project::skills::folder(t.project)
        || folder == act::archive_dir(t.project)
}

/// A note: (path, id, text).
type Entry = (String, String, String);

/// The project's notes by their top folder: (folder, its notes).
fn by_folder(t: &Tend) -> Result<Vec<(String, Vec<Entry>)>> {
    let index = Index::open(t.project)?;
    let mut out: Vec<(String, Vec<Entry>)> = Vec::new();
    for n in index.notes_of(Kind::Note)? {
        let Some((folder, _)) = n.path.split_once('/') else { continue };
        if special(t, folder) {
            continue;
        }
        let body = act::body_of(t.project, &n.path);
        match out.iter_mut().find(|(f, _)| f == folder) {
            Some((_, list)) => list.push((n.path.clone(), n.id.clone(), body)),
            None => out.push((folder.to_string(), vec![(n.path.clone(), n.id.clone(), body)])),
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The day's upkeep; false when the model did not answer (tried again).
pub fn run(t: &Tend) -> Result<bool> {
    if !t.may("upkeep", "writes") {
        return Ok(true);
    }
    Ok(links(t)?
        && gather(t)?
        && split_folders(t)?
        && merge(t)?
        && split_notes(t)?
        && rename(t)?
        && skills(t)?
        && task(t)?)
}

/// The words that name what notes share: the most common word of four
/// letters or more in their titles (file names).
fn shared_name(paths: &[&str]) -> Option<String> {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for p in paths {
        let stem = p.rsplit('/').next().unwrap_or(p).trim_end_matches(".md");
        let words: std::collections::BTreeSet<String> = stem
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 4)
            .map(str::to_lowercase)
            .collect();
        for w in words {
            *counts.entry(w).or_default() += 1;
        }
    }
    let (word, n) = counts.into_iter().max_by_key(|(_, n)| *n)?;
    (n * 2 >= paths.len()).then_some(word)
}

/// A folder past `BIG` notes: the largest group of notes close in meaning
/// (5 or more) that shares a word in its titles becomes a folder of its own.
fn split_folders(t: &Tend) -> Result<bool> {
    let index = Index::open(t.project)?;
    for (folder, notes) in by_folder(t)? {
        if notes.len() <= BIG {
            continue;
        }
        // each note's close ones in the folder, as search measures closeness
        let mut best: Vec<usize> = Vec::new();
        for (i, (_, _, body)) in notes.iter().enumerate() {
            let close: Vec<String> = crate::record::near(&index, Kind::Note, body, notes.len())?
                .into_iter()
                .filter(|(_, sim)| *sim >= 0.45)
                .map(|(p, _)| p.path)
                .collect();
            let group: Vec<usize> = (0..notes.len()).filter(|j| *j == i || close.contains(&notes[*j].0)).collect();
            if group.len() > best.len() && group.len() + 3 < notes.len() {
                best = group;
            }
        }
        if best.len() < 5 {
            continue;
        }
        let paths: Vec<&str> = best.iter().map(|i| notes[*i].0.as_str()).collect();
        let Some(name) = shared_name(&paths) else { continue };
        let sub = format!("{folder}/{}", crate::project::names::slug(&name));
        if t.project.dir.join(&sub).exists() {
            continue;
        }
        let input = format!(
            "Notes of the folder {folder}/:\n{}",
            best.iter()
                .map(|i| format!("- {}: {}", notes[*i].0, flat(&notes[*i].2, 200)))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let qs = [q::same_subject("one", &name)];
        let Ok(a) = t.ask(&input, &qs) else { return Ok(false) };
        let sure = a.get("one").map_or(0.0, |x| x.yes());
        for i in &best {
            let rel = &notes[*i].0;
            let to = format!("{sub}/{}", rel.rsplit('/').next().unwrap_or(rel));
            let p = Proposal::new("upkeep", "split_folder", sure, "yes", json!({"op": "move", "rel": rel, "to": to}))
                .on(&input, &qs[0])
                .because(&format!("{folder}/ has {} notes; these share the subject {name}", notes.len()))
                .quiet()
                .again();
            t.propose(p);
        }
        return Ok(true); // one folder a day
    }
    Ok(true)
}

/// A folder with one note, next to bigger ones: the note goes where it
/// belongs (its folder, left empty, goes).
fn gather(t: &Tend) -> Result<bool> {
    let folders = by_folder(t)?;
    let big: Vec<(String, String)> = folders
        .iter()
        .filter(|(_, n)| n.len() >= 2)
        .map(|(f, n)| {
            let titles: Vec<String> = n
                .iter()
                .take(4)
                .map(|(p, _, _)| p.rsplit('/').next().unwrap_or(p).trim_end_matches(".md").replace('-', " "))
                .collect();
            (f.clone(), titles.join("; "))
        })
        .collect();
    if big.is_empty() {
        return Ok(true);
    }
    for (folder, notes) in folders.iter().filter(|(_, n)| n.len() == 1).take(5) {
        let (rel, _, body) = &notes[0];
        // a note deeper in its folder, or one the user named its folder for: left
        if rel.matches('/').count() != 1 {
            continue;
        }
        // a note no other folder fitted is asked about again after a week
        let key = format!("decide:gathered:{rel}");
        if t.state.get(&key).and_then(|v| v.parse::<i64>().ok()).is_some_and(|at| now() - at < 7 * 86_400) {
            continue;
        }
        let input = format!("Note {rel}:\n{}", clip(body, 1500));
        let fq = q::folder("folder", &big);
        let Ok(a) = t.ask(&input, std::slice::from_ref(&fq)) else { return Ok(false) };
        let place = a.get("folder").and_then(|a| a.choice().map(|(b, s)| (b.to_string(), s)));
        if !place.as_ref().is_some_and(|(f, s)| f != "none" && f != folder && *s >= t.settings.ask) {
            t.state.set(&key, &now().to_string())?;
        }
        if let Some((f, sure)) = place
            && f != "none"
            && f != *folder
        {
            let to = format!("{f}/{}", rel.rsplit('/').next().unwrap_or(rel));
            let p = Proposal::new("upkeep", "gather", sure, &f, json!({"op": "move", "rel": rel, "to": to}))
                .on(&input, &fq)
                .because(&format!("{folder}/ holds only this note"))
                .quiet()
                .again();
            t.propose(p);
        }
    }
    Ok(true)
}

/// Notes close in meaning: when one already says everything the other
/// says, the other is archived (merged by containment: nothing lost).
/// Those neither of which holds the other, yet saying mostly the same, are
/// kept for the agent (`task`); two separate things of one subject are left.
fn merge(t: &Tend) -> Result<bool> {
    let index = Index::open(t.project)?;
    let mut asked = 0;
    let mut seen: Vec<String> = Vec::new();
    let mut for_agent: Vec<(String, String)> = Vec::new();
    for (_, notes) in by_folder(t)? {
        for (rel, id, body) in &notes {
            if asked >= 10 || seen.contains(id) || id.is_empty() {
                continue;
            }
            let key = format!("decide:merged:{id}");
            if t.state.get(&key).is_some() {
                continue;
            }
            for (piece, sim) in crate::record::near(&index, Kind::Note, body, 3)? {
                if piece.id == *id || sim < 0.6 || seen.contains(&piece.id) {
                    continue;
                }
                let input = format!(
                    "Note A ({}):\n{}\n\nNote B ({id}):\n{}",
                    piece.id,
                    clip(&piece.text, 1500),
                    clip(body, 1500)
                );
                let qs = [q::contains("ab", "A", "B"), q::contains("ba", "B", "A"), q::mostly_same("same")];
                let Ok(a) = t.ask(&input, &qs) else { return Ok(false) };
                asked += 1;
                let ab = a.get("ab").map_or(0.0, |x| x.yes());
                let ba = a.get("ba").map_or(0.0, |x| x.yes());
                // the one that holds the other stays; the held one goes
                // (with the question that was answered: the model is tried on it later)
                let (keep, gone, gone_rel, sure, asked_of) = if ab >= ba {
                    (piece.id.clone(), id.clone(), rel.clone(), ab, &qs[0])
                } else {
                    (id.clone(), piece.id.clone(), piece.path.clone(), ba, &qs[1])
                };
                if sure >= t.settings.ask {
                    let action =
                        json!({"op": "archive", "rel": gone_rel, "reason": format!("everything it says is in {keep}")});
                    let p = Proposal::new("upkeep", "contains", sure, "yes", action)
                        .on(&input, asked_of)
                        .evidence(true)
                        .because(&format!("close in meaning to {keep}"))
                        .again()
                        .patient();
                    t.propose(p);
                } else if ab < 0.3 && ba < 0.3 && a.get("same").is_some_and(|x| x.yes() >= t.settings.act) {
                    // each has something of its own, yet they say mostly the
                    // same: one note needs writing (the agent's task)
                    for_agent.push((piece.id.clone(), id.clone()));
                }
                seen.extend([piece.id.clone(), gone]);
                break;
            }
            // one waiting for its second look is looked at again tomorrow
            if !super::jobs::waiting(t, "archive|") {
                t.state.set(&key, &now().to_string())?;
            }
        }
    }
    if let Some((a, b)) = for_agent.first()
        && t.state.get(TASK).is_none_or(|v| v.is_empty())
    {
        let task = json!({"ids": [a, b], "given": 0});
        t.state.set(TASK, &task.to_string())?;
    }
    Ok(true)
}

/// A note with separate subjects under its headings (two or more `## `
/// sections): split at them, each part a note of its own with its words;
/// the whole goes to the archive (`pg undo` puts it back).
fn split_notes(t: &Tend) -> Result<bool> {
    let mut asked = 0;
    for (_, notes) in by_folder(t)? {
        for (rel, id, body) in notes {
            if asked >= 3 || id.is_empty() || t.state.get(&format!("decide:split:{id}")).is_some() {
                continue;
            }
            let sections: Vec<&str> = body.split("\n## ").skip(1).collect();
            if sections.len() < 2 || body.len() < 600 {
                continue;
            }
            let input = format!("Note {rel}:\n{}", clip(&body, 3000));
            let qs = [q::separate_sections("sep")];
            let Ok(a) = t.ask(&input, &qs) else { return Ok(false) };
            asked += 1;
            let sure = a.get("sep").map_or(0.0, |x| x.yes());
            let action = json!({"op": "split", "rel": rel});
            let p = Proposal::new("upkeep", "split_note", sure, "yes", action)
                .on(&input, &qs[0])
                .evidence(true)
                .because("its headings hold separate subjects")
                .quiet()
                .again()
                .patient();
            t.propose(p);
            if !super::jobs::waiting(t, &format!("split|{rel}")) {
                t.state.set(&format!("decide:split:{id}"), &now().to_string())?;
            }
        }
    }
    Ok(true)
}

/// Names that say nothing of a note.
fn bad_name(stem: &str) -> bool {
    let base = stem.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-');
    matches!(base, "note" | "notes" | "misc" | "untitled" | "new" | "new-note" | "temp" | "tmp" | "stuff" | "todo" | "")
}

/// A note named note-2 or misc: renamed after its own heading or first
/// sentence (code makes the name; the model says whether it fits).
fn rename(t: &Tend) -> Result<bool> {
    for (_, notes) in by_folder(t)? {
        for (rel, _, body) in notes.iter().take(40) {
            let Some((folder, file)) = rel.rsplit_once('/') else { continue };
            if !bad_name(file.trim_end_matches(".md")) {
                continue;
            }
            let first = body
                .lines()
                .map(|l| l.trim_start_matches('#').trim())
                .find(|l| l.split_whitespace().count() >= 2)
                .unwrap_or("");
            let words: Vec<&str> = first.split_whitespace().take(6).collect();
            let name = crate::project::names::slug(&words.join(" "));
            if name.is_empty() || bad_name(&name) {
                continue;
            }
            let to = format!("{folder}/{name}.md");
            let input = format!("Note {rel}:\n{}", clip(body, 1500));
            let qs = [q::fair_name("name", &name.replace('-', " "))];
            let Ok(a) = t.ask(&input, &qs) else { return Ok(false) };
            let sure = a.get("name").map_or(0.0, |x| x.yes());
            let p = Proposal::new("upkeep", "rename", sure, "yes", json!({"op": "move", "rel": rel, "to": to}))
                .on(&input, &qs[0])
                .because("its name says nothing of it")
                .quiet()
                .again();
            t.propose(p);
        }
    }
    Ok(true)
}

/// A skill another skill already holds: archived (only by containment, so
/// no lesson is lost).
fn skills(t: &Tend) -> Result<bool> {
    let index = Index::open(t.project)?;
    let mut asked = 0;
    for n in index.notes_of(Kind::Note)? {
        if asked >= 5 || n.id.is_empty() || !crate::project::skills::is_skill(t.project, &n.path) {
            continue;
        }
        let key = format!("decide:skillkept:{}", n.id);
        if t.state.get(&key).is_some() {
            continue;
        }
        let body = act::body_of(t.project, &n.path);
        for (piece, sim) in crate::record::near(&index, Kind::Note, &body, 3)? {
            if piece.id == n.id || sim < 0.6 || !crate::project::skills::is_skill(t.project, &piece.path) {
                continue;
            }
            let input = format!(
                "Skill A ({}):\n{}\n\nSkill B ({}):\n{}",
                piece.id,
                clip(&piece.text, 1500),
                n.id,
                clip(&body, 1500)
            );
            let qs = [q::contains("ab", "A", "B")];
            let Ok(a) = t.ask(&input, &qs) else { return Ok(false) };
            asked += 1;
            let sure = a.get("ab").map_or(0.0, |x| x.yes());
            let action = json!({"op": "archive", "rel": n.path, "reason": format!("everything it says is in the skill {}", piece.id)});
            let p = Proposal::new("upkeep", "contains", sure, "yes", action)
                .on(&input, &qs[0])
                .evidence(true)
                .because("another skill holds it")
                .quiet()
                .again()
                .patient();
            t.propose(p);
            break;
        }
        if !super::jobs::waiting(t, &format!("archive|{}", n.path)) {
            t.state.set(&key, &now().to_string())?;
        }
    }
    Ok(true)
}

/// [[links]] that lead nowhere, to a note that was moved: pointed to where
/// it went (from pg's own record of the moves). No model needed.
fn links(t: &Tend) -> Result<bool> {
    let all: Vec<String> = crate::project::scan::notes(&t.project.dir).into_iter().map(|f| f.rel).collect();
    let paths = crate::search::graph::WikiPaths::new(all.iter().map(String::as_str));
    let moves: Vec<(String, String)> = t
        .state
        .journal(0)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| match e.did {
            crate::state::journal::Did::Mv { from, to } => Some((from, to)),
            _ => None,
        })
        .collect();
    if moves.is_empty() {
        return Ok(true);
    }
    for rel in &all {
        let Ok(text) = crate::project::files::read_text(&t.project.dir.join(rel)) else { continue };
        if !text.contains("[[") {
            continue;
        }
        let mut rest = text.as_str();
        while let Some(i) = rest.find("[[") {
            let after = &rest[i + 2..];
            let Some(j) = after.find("]]") else { break };
            let inner = &after[..j];
            rest = &after[j..];
            let target = inner[..inner.find(['|', '#', '^']).unwrap_or(inner.len())].trim();
            if target.is_empty() || paths.resolve(target, rel).is_some() {
                continue;
            }
            // where a note of that name went, last
            let stem = target.trim_end_matches(".md").to_lowercase();
            let went = moves.iter().rev().find(|(from, _)| {
                let f = from.trim_end_matches(".md").to_lowercase();
                f == stem || f.ends_with(&format!("/{stem}"))
            });
            let Some((_, to)) = went else { continue };
            if !t.project.dir.join(to).is_file() {
                continue;
            }
            let new = if target.contains('/') {
                to.trim_end_matches(".md").to_string()
            } else {
                to.rsplit('/').next().unwrap_or(to).trim_end_matches(".md").to_string()
            };
            let action = json!({"op": "relink", "rel": rel, "from": target, "to": new});
            let p = Proposal::new("upkeep", "relink", 1.0, "yes", action)
                .evidence(true)
                .because("the link leads nowhere; pg moved that note there")
                .again();
            t.propose(p);
        }
    }
    Ok(true)
}

/// A merge by the agent that lost something: {"text", "at"} (the brief says
/// it for a week).
pub const LOST: &str = "decide:lost";

/// The upkeep task for the agent: notes that say nearly the same, neither
/// holding the other ({"ids", "given", "rel"...}).
pub const TASK: &str = "decide:task";

/// The task given to an agent at `pg finish`, once (cli/finish.rs): a line.
pub fn task_line(state: &crate::state::State) -> Option<String> {
    let mut v: serde_json::Value = serde_json::from_str(&state.get(TASK)?).ok()?;
    if v["given"].as_i64().unwrap_or(0) > 0 {
        return None;
    }
    let ids: Vec<String> =
        v["ids"].as_array()?.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>();
    if ids.len() < 2 {
        return None;
    }
    v["given"] = json!(now());
    let _ = state.set(TASK, &v.to_string());
    Some(format!(
        "upkeep, when you have room (not now if the user waits): {} and {} say nearly the same; merge them into one note in their words (pg write), then pg rm the other; pg checks that nothing was lost",
        ids[0], ids[1]
    ))
}

/// After the task: when one of the two notes was taken out, does the one
/// left hold all it said? If not, the brief says so (it is in .archive/).
fn task(t: &Tend) -> Result<bool> {
    let Some(v) = t.state.get(TASK).and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok()) else {
        return Ok(true);
    };
    let given = v["given"].as_i64().unwrap_or(0);
    if given == 0 {
        return Ok(true);
    }
    let ids: Vec<String> =
        v["ids"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
    let index = Index::open(t.project)?;
    let present: Vec<&String> = ids.iter().filter(|id| index.note_by_ref(id).ok().flatten().is_some()).collect();
    if present.len() == ids.len() {
        // not done yet; let go after a week
        if now() - given > 7 * 86_400 {
            t.state.set(TASK, "")?;
        }
        return Ok(true);
    }
    let Some(kept) = present.first() else {
        t.state.set(TASK, "")?;
        return Ok(true);
    };
    let gone: Vec<&String> = ids.iter().filter(|id| !present.contains(id)).collect();
    let kept_text = index.note_by_ref(kept)?.map(|r| act::body_of(t.project, &r.path)).unwrap_or_default();
    for g in gone {
        // the taken-out note, in .archive/
        let Some(old) = archived_text(t, g) else { continue };
        let input =
            format!("Note A ({kept}):\n{}\n\nNote B ({g}, taken out):\n{}", clip(&kept_text, 2000), clip(&old, 2000));
        let qs = [q::contains("ab", "A", "B")];
        let Ok(a) = t.ask(&input, &qs) else { return Ok(false) };
        if a.get("ab").map_or(0.0, |x| x.yes()) < t.settings.ask {
            let line = format!(
                "{g} was merged into {kept}, but {kept} does not hold all {g} said: bring it back from .archive/ (pg mv) or add what is missing"
            );
            t.state.set(LOST, &json!({"text": line, "at": now()}).to_string())?;
        }
    }
    t.state.set(TASK, "")?;
    Ok(true)
}

/// The text of a note taken out to .archive/, found by its id.
fn archived_text(t: &Tend, id: &str) -> Option<String> {
    let mut stack = vec![t.project.dir.join(crate::cli::rm::ARCHIVE)];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(text) = crate::project::files::read_text(&p) {
                let n = Note::parse(&text);
                if n.id() == Some(id) {
                    return Some(n.body);
                }
            }
        }
    }
    None
}
