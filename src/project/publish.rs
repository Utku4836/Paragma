//! Project skills where the agents look for them. A skill lives in memory
//! (`<project>-skills/<topic>/<name>.md`); a copy goes into the project's
//! code folders as `.claude/skills/<name>/SKILL.md` (Claude Code) and
//! `.agents/skills/<name>/SKILL.md` (Codex, Antigravity, OpenCode), so the
//! agent lists it by itself and opens it when its description fits. Copies
//! are written again when the skill changes and taken out with it. They
//! stay out of git (`.git/info/exclude`), and a skill somebody else put
//! there is never touched.
//!
//! A copy somebody corrected is not written over: the correction is taken
//! into the skill when the skill is still as the copy was written from, and
//! else both stay as they are. The next open says which.

use super::{Project, files, skills};
use crate::note::Note;
use crate::output::one_line;
use crate::state::State;
use crate::sync::repo::fingerprint;
use std::path::{Path, PathBuf};

/// Where, and the agents that look there.
const PLACES: &[(&str, &[&str])] =
    &[(".claude/skills", &["claude"]), (".agents/skills", &["codex", "antigravity", "opencode"])];
/// The line that says a SKILL.md is pg's copy.
const MARK: &str = "<!-- paragma: a copy of ";
/// Characters of a description agents read.
const DESCRIPTION: usize = 600;
const EXCLUDE: &str = "# Paragma's copies of project skills";
/// What follows the skill's path in that line.
const THERE: &str = "; edit it there";
/// The corrections taken, kept in the project's state until an open says so.
const SAID: &str = "skill-said";

/// A skill as an agent's skill file: its folder's name, the skill's path
/// and the text. The text holds its own fingerprint, so a change to the
/// file is seen.
struct Copy {
    name: String,
    skill: String,
    text: String,
}

/// A copy somebody changed after pg wrote it.
struct Edited {
    file: PathBuf,
    skill: String,
    text: String,
}

/// Brings the copies in these folders up to date; how many changed.
pub fn publish(project: &Project, folders: &[PathBuf]) -> usize {
    take_in(project, folders);
    let copies = copies(project);
    folders.iter().filter(|f| f.is_dir()).map(|f| into(project, f, &copies)).sum()
}

fn copies(project: &Project) -> Vec<Copy> {
    let mut copies: Vec<Copy> = Vec::new();
    for skill in skills::local(project) {
        let Some(mut c) = copy(project, &skill) else { continue };
        // release/publish and release-publish are two skills
        let (first, mut n) = (c.name.clone(), 2);
        while copies.iter().any(|x| x.name == c.name) {
            let short: String = first.chars().take(60).collect();
            let name = format!("{short}-{n}");
            c.text = c.text.replacen(&format!("name: {}\n", c.name), &format!("name: {name}\n"), 1);
            c.name = name;
            n += 1;
        }
        copies.push(c);
    }
    for c in &mut copies {
        let print = print_of(&c.text);
        c.text = c.text.replacen(&format!(".md{THERE}"), &format!(".md #{print:016x}{THERE}"), 1);
    }
    copies
}

/// The skill a copy is of, and the fingerprint it was written with (none:
/// written by an earlier pg).
fn mark(text: &str) -> Option<(&str, Option<u64>)> {
    let line = text[text.find(MARK)? + MARK.len()..].lines().next()?;
    let head = line.rsplit_once(THERE).map_or(line, |(head, _)| head);
    let (head, print) = match head.rsplit_once(" #") {
        Some((head, hex)) => (head, u64::from_str_radix(hex, 16).ok()),
        None => (head, None),
    };
    Some((head.strip_suffix(".md")?, print))
}

fn print_of(text: &str) -> u64 {
    fingerprint(text.replace("\r\n", "\n").trim_end().as_bytes())
}

/// A skill file's description and body, and whether it holds more than a
/// skill takes.
fn parts(text: &str) -> (Option<String>, String, bool) {
    let (props, rest) = crate::note::split_props(text);
    let description = props.text("description").map(str::to_string);
    let more = props.iter().any(|(k, _)| k != "name" && k != "description")
        || (description.is_none() && props.get("description").is_some());
    let body: Vec<&str> = rest.lines().filter(|l| !l.starts_with(MARK)).collect();
    (description, body.join("\n").trim().to_string(), more)
}

/// Whether somebody changed the copy since pg wrote it. `current`: what
/// would be written now, when the skill is there.
fn edited(project: &Project, file: &Path, text: &str, current: Option<&Copy>) -> bool {
    match mark(text).and_then(|m| m.1) {
        Some(print) => print_of(&text.replacen(&format!(" #{print:016x}{THERE}"), THERE, 1)) != print,
        // an earlier pg's: it says something else than the skill and was
        // written after it
        None => current.is_some_and(|c| {
            let at = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
            let (ours, theirs) = (parts(&c.text), parts(text));
            (ours.0, ours.1) != (theirs.0, theirs.1) && at(file) > at(&project.dir.join(format!("{}.md", c.skill)))
        }),
    }
}

fn edited_copies(project: &Project, folders: &[PathBuf], copies: &[Copy]) -> Vec<Edited> {
    let mut out = Vec::new();
    for folder in folders {
        for (place, _) in PLACES {
            let dir = folder.join(place);
            if dir.is_symlink() {
                continue;
            }
            for old in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let file = old.path().join("SKILL.md");
                let Ok(text) = std::fs::read_to_string(&file) else { continue };
                if !is_copy_text(&text, project) {
                    continue;
                }
                let Some((skill, _)) = mark(&text) else { continue };
                let current = copies.iter().find(|c| c.skill == skill);
                if edited(project, &file, &text, current) {
                    out.push(Edited { skill: skill.to_string(), file, text });
                }
            }
        }
    }
    out.sort_by(|a, b| (&a.skill, &a.file).cmp(&(&b.skill, &b.file)));
    out
}

/// Whether any copy was changed, told without reading the skills.
fn any_edited(project: &Project, folders: &[PathBuf]) -> bool {
    folders.iter().any(|folder| {
        PLACES.iter().any(|(place, _)| {
            let there = std::fs::read_dir(folder.join(place)).into_iter().flatten().flatten();
            there.into_iter().any(|e| {
                std::fs::read_to_string(e.path().join("SKILL.md")).is_ok_and(|text| {
                    is_copy_text(&text, project)
                        && mark(&text).and_then(|m| m.1).is_none_or(|print| {
                            print_of(&text.replacen(&format!(" #{print:016x}{THERE}"), THERE, 1)) != print
                        })
                })
            })
        })
    })
}

/// Takes into their skills the copies somebody corrected, where only the
/// copy changed (`said` tells it).
pub fn take_in(project: &Project, folders: &[PathBuf]) {
    if !any_edited(project, folders) {
        return;
    }
    let copies = copies(project);
    let all = edited_copies(project, folders, &copies);
    for theirs in all.chunk_by(|a, b| a.skill == b.skill) {
        let Some(current) = copies.iter().find(|c| c.skill == theirs[0].skill) else { continue };
        let (description, body, _) = parts(&theirs[0].text);
        let same = theirs.iter().all(|t| {
            let (d, b, more) = parts(&t.text);
            !more && d == description && b == body
        });
        if !same || body.is_empty() {
            continue;
        }
        let ours = parts(&current.text);
        let description = description.filter(|d| Some(d) != ours.0.as_ref() && !d.trim().is_empty());
        if body != ours.1 || description.is_some() {
            // the skill changed too since one of them was written
            let now = mark(&current.text).and_then(|m| m.1);
            if theirs.iter().any(|t| mark(&t.text).and_then(|m| m.1).is_some_and(|p| Some(p) != now)) {
                continue;
            }
            let Some(said) = correct(project, &current.skill, &body, description.as_deref(), &theirs[0].file) else {
                continue;
            };
            if let Ok(state) = State::open(project) {
                let mut all = state.get(SAID).unwrap_or_default();
                all.push_str(&said);
                all.push('\n');
                let _ = state.set(SAID, &all);
            }
        }
        if let Some(new) = self::copies(project).into_iter().find(|c| c.skill == current.skill) {
            for t in theirs {
                let _ = files::write_atomic(&t.file, new.text.as_bytes());
            }
        }
    }
}

/// Writes a copy's correction into its skill, as a change of its own
/// (`pg undo` takes it back); what to say of it.
fn correct(project: &Project, skill: &str, body: &str, description: Option<&str>, copy: &Path) -> Option<String> {
    let rel = format!("{skill}.md");
    let before = files::read_text(&project.dir.join(&rel)).ok()?;
    let (mut body, found) = crate::record::secrets::mask(body);
    body.push('\n');
    let change = crate::safe::change(crate::safe::By::Auto, "skill copy");
    crate::index::update_note_checked(project, &rel, Some(&before), |note, _, _| {
        let gap = if note.body.starts_with('\n') { "\n" } else { "" };
        note.body = format!("{gap}{body}");
        if let Some(d) = description {
            note.props.set_text("description", d);
        }
        Ok(())
    })
    .ok()?;
    let undo = change.number().map(|n| format!(" (pg undo {n} takes it back)")).unwrap_or_default();
    let masked = if found.is_empty() { "" } else { ", keys in it masked" };
    Some(format!("the skill {skill} was corrected in its copy {}: taken into the skill{masked}{undo}", copy.display()))
}

/// What an open says about the copies: the corrections taken since the last
/// one (once), and those left as they are.
pub fn said(project: &Project, state: &State, folders: &[PathBuf]) -> Vec<String> {
    let mut out: Vec<String> = state.get(SAID).unwrap_or_default().lines().map(str::to_string).collect();
    if !out.is_empty() {
        let _ = state.set(SAID, "");
    }
    if !any_edited(project, folders) {
        return out;
    }
    let copies = copies(project);
    for theirs in edited_copies(project, folders, &copies).chunk_by(|a, b| a.skill == b.skill) {
        let skill = &theirs[0].skill;
        let files = theirs.iter().map(|t| t.file.display().to_string()).collect::<Vec<_>>().join(", ");
        out.push(if copies.iter().any(|c| c.skill == *skill) {
            format!(
                "a copy of the skill {skill} was changed and not taken into it (the skill changed too, its copies differ, or it holds what a skill cannot): neither is touched; put what should stay into the skill (pg write {skill}), then delete {files}"
            )
        } else {
            format!("a copy of the skill {skill}, which has none now, was changed and is left: {files}")
        });
    }
    out
}

/// Whether the folder has a copy of one of the project's skills.
pub fn any(project: &Project, folder: &Path) -> bool {
    PLACES.iter().any(|(place, _)| {
        let there = std::fs::read_dir(folder.join(place)).into_iter().flatten().flatten();
        there.into_iter().any(|e| is_copy(&e.path().join("SKILL.md"), project))
    })
}

/// Takes every copy out of these folders.
pub fn withdraw(project: &Project, folders: &[PathBuf]) -> usize {
    folders.iter().map(|f| into(project, f, &[])).sum()
}

fn into(project: &Project, folder: &Path, copies: &[Copy]) -> usize {
    let mut changed = 0;
    let known = crate::agents::known();
    for (place, agents) in PLACES {
        let dir = folder.join(place);
        // a link somewhere else is not this folder's to write into
        if dir.is_symlink() || (copies.is_empty() && !dir.is_dir()) {
            continue;
        }
        for old in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = old.file_name().to_string_lossy().into_owned();
            let file = old.path().join("SKILL.md");
            if !copies.iter().any(|c| c.name == name)
                && is_copy(&file, project)
                && !std::fs::read_to_string(&file).is_ok_and(|t| self::edited(project, &file, &t, None))
                && crate::safe::remove(&file).is_ok()
            {
                crate::safe::remove_empty_dir(&old.path()); // only when nothing else is in it
                changed += 1;
            }
        }
        // only for an agent that is on this computer
        let used = known.iter().any(|a| a.installed && agents.contains(&a.id));
        for c in copies.iter().filter(|_| used) {
            let file = dir.join(&c.name).join("SKILL.md");
            let there = std::fs::read_to_string(&file).ok();
            // somebody's own, or a correction, is not written over
            if there.as_deref() == Some(c.text.as_str())
                || there
                    .as_deref()
                    .is_some_and(|t| !is_copy_text(t, project) || self::edited(project, &file, t, Some(c)))
            {
                continue;
            }
            if crate::safe::create_dir(&dir.join(&c.name)).is_ok()
                && files::write_atomic(&file, c.text.as_bytes()).is_ok()
            {
                changed += 1;
            }
        }
        if copies.is_empty() {
            crate::safe::remove_empty_dir(&dir);
        }
    }
    if !copies.is_empty() {
        keep_out_of_git(project, folder, copies);
    }
    changed
}

fn is_copy(file: &Path, project: &Project) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| is_copy_text(&t, project))
}

fn is_copy_text(text: &str, project: &Project) -> bool {
    text.contains(&format!("{MARK}{}/", skills::folder(project)))
}

/// The copies named in the folder's own ignore list, which git shares with
/// nobody.
fn keep_out_of_git(project: &Project, folder: &Path, copies: &[Copy]) {
    let Some(exclude) = crate::code::git::exclude_file(folder) else { return };
    let old = std::fs::read_to_string(&exclude).unwrap_or_default();
    let mut new = old.clone();
    for c in copies {
        for (place, _) in PLACES {
            let line = format!("**/{place}/{}/", c.name);
            // a skill of the user's own under this name is theirs to commit
            let file = folder.join(place).join(&c.name).join("SKILL.md");
            if file.is_file() && !is_copy(&file, project) {
                continue;
            }
            if !old.lines().any(|l| l.trim() == line) {
                if !new.contains(EXCLUDE) {
                    if !new.is_empty() && !new.ends_with('\n') {
                        new.push('\n');
                    }
                    new.push_str(&format!("{EXCLUDE}\n"));
                }
                new.push_str(&format!("{line}\n"));
            }
        }
    }
    if new != old {
        let _ = files::write_atomic(&exclude, new.as_bytes());
    }
}

fn copy(project: &Project, skill: &skills::Skill) -> Option<Copy> {
    let file = project.dir.join(format!("{}.md", skill.path));
    let note = Note::parse(&files::read_text(&file).ok()?);
    if matches!(note.props.text("status"), Some("superseded" | "archived" | "draft"))
        || note.props.text("superseded_by").is_some()
    {
        return None;
    }
    let (body, found) = crate::record::secrets::mask(note.body.trim());
    if !found.is_empty() {
        return None; // a key does not go into the code folder
    }
    let name = name_of(project, &skill.path);
    let description = serde_json::to_string(&description(&note, &skill.about)).ok()?;
    Some(Copy {
        text: format!(
            "---\nname: {name}\ndescription: {description}\n---\n{MARK}{}.md{THERE}: pg write {} -->\n\n{body}\n",
            skill.path, skill.path
        ),
        skill: skill.path.clone(),
        name,
    })
}

/// "shop-release-publish": agents take small letters, digits and dashes,
/// and the project's name tells whose it is.
fn name_of(project: &Project, path: &str) -> String {
    let rest = path.split_once('/').map_or(path, |(_, r)| r);
    let plain = plain_letters(&format!("{} {}", project.name, rest.replace('/', " ")));
    let slug = super::names::slug(&plain);
    slug.chars().take(64).collect::<String>().trim_end_matches('-').to_string()
}

/// "yayın çıkarma" as "yayin cikarma": letters every agent takes.
fn plain_letters(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.nfd()
        .filter_map(|c| match c {
            'ı' => Some('i'),
            'ß' => Some('s'),
            'ø' | 'Ø' => Some('o'),
            'ł' | 'Ł' => Some('l'),
            'đ' | 'Đ' => Some('d'),
            c if c.is_ascii() => Some(c),
            c if c.is_alphanumeric() => Some('x'),
            _ => None,
        })
        .collect()
}

/// When to open it: its `description`, else its lines "When: ..." and
/// "Not when: ...", else what it is about.
fn description(note: &Note, about: &str) -> String {
    if let Some(d) = note.props.text("description").filter(|d| !d.trim().is_empty()) {
        return one_line(d, DESCRIPTION);
    }
    let line = |start: &str| {
        note.body.lines().map(str::trim).find_map(|l| l.strip_prefix(start)).map(|l| l.trim().to_string())
    };
    let about = about.trim_start_matches("When:").trim().to_string();
    match (line("When:"), line("Not when:")) {
        (Some(w), Some(n)) => one_line(&format!("Use when {w} Not when {n}"), DESCRIPTION),
        (Some(w), None) => one_line(&format!("Use when {w}"), DESCRIPTION),
        _ => one_line(&about, DESCRIPTION),
    }
}
