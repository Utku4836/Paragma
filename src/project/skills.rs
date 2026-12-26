//! A project's own skills: what its conversations learned to do here, kept
//! where the notes are, in `<project>-skills/` (made empty with the
//! project). The agent writes them (`pg write <project>-skills/<topic>/<name>`):
//! errors that keep coming back and their fixes, problems met again and
//! again, how this project must be done. One topic a file, by category in
//! folders, plainly named; kept current. The brief names them; `pg find`
//! searches them with the notes; `pg read` and `pg skill <name>` read one.

use super::Project;
use std::path::{Path, PathBuf};

/// The skills folder's name in the project: "<project>-skills".
pub fn folder(project: &Project) -> String {
    format!("{}-skills", project.name)
}

pub fn dir(project: &Project) -> PathBuf {
    project.dir.join(folder(project))
}

/// Makes the folder when it is not there (a project from before 0.6, or a
/// computer the empty folder did not sync to).
pub fn ensure(project: &Project) {
    let d = dir(project);
    if !d.is_dir() {
        let _ = crate::safe::create_dir(&d);
    }
}

/// Whether a note's path in the project is one of its skills.
pub fn is_skill(project: &Project, rel: &str) -> bool {
    let rel = rel.replace('\\', "/");
    rel.strip_prefix(&folder(project)).is_some_and(|r| r.starts_with('/'))
}

/// A skill: its path in the project (without .md) and what it is about.
#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub path: String,
    pub about: String,
}

/// The project's skills, by path.
pub fn list(project: &Project) -> Vec<Skill> {
    let mut out = Vec::new();
    let private = super::personal::ProjectBoundary::for_project(&project.dir);
    walk(&dir(project), &folder(project), &mut out, false, private.as_ref());
    out.sort_by_key(|s| s.path.to_lowercase());
    out
}

/// Only ordinary files in this project may be published as MCP prompts.
pub fn local(project: &Project) -> Vec<Skill> {
    let mut out = Vec::new();
    let private = super::personal::ProjectBoundary::for_project(&project.dir);
    walk(&dir(project), &folder(project), &mut out, true, private.as_ref());
    out.sort_by_key(|s| s.path.to_lowercase());
    out
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<Skill>, local: bool, private: Option<&super::personal::ProjectBoundary>) {
    if local && dir.is_symlink() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if local && !e.file_type().is_ok_and(|t| t.is_file() || t.is_dir()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = e.path();
        let here = format!("{rel}/{name}");
        if path.is_dir() {
            walk(&path, &here, out, local, private);
        } else if let Some(stem) = name.strip_suffix(".md")
            && !private.is_some_and(|scope| scope.excludes(&path))
        {
            let text = super::files::read_text(&path).unwrap_or_default();
            out.push(Skill { path: format!("{rel}/{stem}"), about: about(&text, stem) });
        }
    }
}

/// What a skill is about, in a line: its description, else its first
/// heading, else its title, else its first line. A title that is only the
/// file's name (pg write names a note after it) says nothing: the first
/// line goes before it.
pub fn about(text: &str, name: &str) -> String {
    let note = crate::note::Note::parse(text);
    let said = |key: &str| note.props.text(key).filter(|v| !v.trim().is_empty()).map(str::to_string);
    let heading = note
        .body
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix('#'))
        .map(|h| h.trim_start_matches('#').trim().to_string());
    let first = note.body.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string);
    let plain = |s: &str| s.to_lowercase().replace(['-', '_'], " ");
    let title = said("title").filter(|t| plain(t) != plain(name));
    let when = note.body.lines().map(str::trim).find(|l| l.starts_with("When:")).map(str::to_string);
    let line =
        said("description").or(when).or(heading).or(title).or(first).or_else(|| said("title")).unwrap_or_default();
    crate::output::one_line(&line, 100)
}

/// Files of the code a skill names that are no longer there: a path in
/// backticks whose first folder is in one of the project's code folders,
/// but not the file. Patterns and placeholders are not files.
pub fn gone(text: &str, folders: &[PathBuf]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split('`').skip(1).step_by(2).flat_map(str::split_whitespace) {
        let word =
            word.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')')).trim_start_matches("./");
        let Some((first, rest)) = word.split_once('/') else { continue };
        let plain = word.chars().all(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'));
        let is_file = rest
            .rsplit('/')
            .next()
            .is_some_and(|n| n.rsplit_once('.').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty()));
        let placeholder = word.contains("X.Y") || word.contains("..");
        if first.is_empty() || !plain || !is_file || placeholder || out.iter().any(|o| o == word) {
            continue;
        }
        let known = folders.iter().any(|f| f.join(first).is_dir());
        if known && !folders.iter().any(|f| f.join(word).exists()) {
            out.push(word.to_string());
        }
    }
    out
}

/// The skill a name gives: its path, a file's name anywhere in the folder,
/// or the part of its path after the folder. Several: all of them.
pub fn named(project: &Project, name: &str) -> Vec<Skill> {
    let want = name.trim().trim_end_matches(".md").replace('\\', "/").to_lowercase();
    let all = list(project);
    let exact: Vec<Skill> = all
        .iter()
        .filter(|s| {
            let p = s.path.to_lowercase();
            p == want || p.split_once('/').is_some_and(|(_, rest)| rest == want)
        })
        .cloned()
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    all.into_iter().filter(|s| s.path.to_lowercase().rsplit('/').next() == Some(want.as_str())).collect()
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/project/skills.rs"]
mod tests;
