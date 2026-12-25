//! Project skills where the agents look for them. A skill lives in memory
//! (`<project>-skills/<topic>/<name>.md`); a copy goes into the project's
//! code folders as `.claude/skills/<name>/SKILL.md` (Claude Code) and
//! `.agents/skills/<name>/SKILL.md` (Codex, Antigravity, OpenCode), so the
//! agent lists it by itself and opens it when its description fits. Copies
//! are written again when the skill changes and taken out with it. They
//! stay out of git (`.git/info/exclude`), and a skill somebody else put
//! there is never touched.

use super::{Project, files, skills};
use crate::note::Note;
use crate::output::one_line;
use std::path::{Path, PathBuf};

/// Where, and the agents that look there.
const PLACES: &[(&str, &[&str])] =
    &[(".claude/skills", &["claude"]), (".agents/skills", &["codex", "antigravity", "opencode"])];
/// The line that says a SKILL.md is pg's copy.
const MARK: &str = "<!-- paragma: a copy of ";
/// Characters of a description agents read.
const DESCRIPTION: usize = 600;
const EXCLUDE: &str = "# Paragma's copies of project skills";

/// A skill as an agent's skill file: its folder's name and the text.
struct Copy {
    name: String,
    text: String,
}

/// Brings the copies in these folders up to date; how many changed.
pub fn publish(project: &Project, folders: &[PathBuf]) -> usize {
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
    folders.iter().filter(|f| f.is_dir()).map(|f| into(project, f, &copies)).sum()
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
            if !copies.iter().any(|c| c.name == name) && is_copy(&file, project) && std::fs::remove_file(&file).is_ok()
            {
                let _ = std::fs::remove_dir(old.path()); // only when nothing else is in it
                changed += 1;
            }
        }
        // only for an agent that is on this computer
        let used = known.iter().any(|a| a.installed && agents.contains(&a.id));
        for c in copies.iter().filter(|_| used) {
            let file = dir.join(&c.name).join("SKILL.md");
            let there = std::fs::read_to_string(&file).ok();
            if there.as_deref() == Some(c.text.as_str()) || (there.is_some() && !is_copy(&file, project)) {
                continue;
            }
            if std::fs::create_dir_all(dir.join(&c.name)).is_ok()
                && files::write_atomic(&file, c.text.as_bytes()).is_ok()
            {
                changed += 1;
            }
        }
        if copies.is_empty() {
            let _ = std::fs::remove_dir(&dir);
        }
    }
    if !copies.is_empty() {
        keep_out_of_git(project, folder, copies);
    }
    changed
}

fn is_copy(file: &Path, project: &Project) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| t.contains(&format!("{MARK}{}/", skills::folder(project))))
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
            "---\nname: {name}\ndescription: {description}\n---\n{MARK}{}.md; edit it there: pg write {} -->\n\n{body}\n",
            skill.path, skill.path
        ),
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
