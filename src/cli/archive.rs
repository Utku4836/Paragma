//! The notes `pg rm` took out, kept in the project's `.archive/`: not part
//! of its memory, so search and `ls` leave them out. Asked for by name they
//! are read, and a search whose words one of them holds better than every
//! current note says so in a line.

use super::rm::ARCHIVE;
use crate::note::Note;
use crate::project::Project;

/// Files and bytes looked through at most: a line about the past is not
/// worth a slow search.
const FILES: usize = 2000;
const BYTES: u64 = 256 * 1024;
/// The words of a search an archived note must hold, at least.
const FEWEST: usize = 2;

/// The archived notes, as paths in the project (".archive/physics/old").
fn paths(project: &Project) -> Vec<String> {
    let mut out = Vec::new();
    let mut folders = vec![project.dir.join(ARCHIVE)];
    while let Some(folder) = folders.pop() {
        for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(kind) = e.file_type() else { continue };
            let path = e.path();
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|x| x == "md") {
                out.push(project.rel(&path).trim_end_matches(".md").to_string());
            }
            if out.len() >= FILES {
                return out;
            }
        }
    }
    out.sort();
    out
}

/// The text of an archived note, by its path in the project.
pub fn read(project: &Project, target: &str) -> Option<String> {
    let rel = target.replace('\\', "/");
    let rel = rel.trim_end_matches(".md");
    // only a path the archive itself lists: nothing outside it
    if !rel.starts_with(&format!("{ARCHIVE}/")) || !paths(project).iter().any(|p| p == rel) {
        return None;
    }
    text(project, rel)
}

fn text(project: &Project, rel: &str) -> Option<String> {
    let file = project.dir.join(format!("{rel}.md"));
    if std::fs::metadata(&file).ok()?.len() > BYTES {
        return None;
    }
    crate::project::files::read_text(&file).ok()
}

/// The last piece of a note's path, compared.
fn name(path: &str) -> String {
    path.trim_end_matches(".md").rsplit('/').next().unwrap_or(path).to_lowercase()
}

/// Where a note that is not at `target` may be: the notes of the same name
/// elsewhere, else one of that name in the archive.
pub fn elsewhere(project: &Project, target: &str) -> Option<String> {
    let wanted = name(target);
    if wanted.is_empty() {
        return None;
    }
    let notes = crate::index::Index::open(project).ok()?.notes().ok()?;
    let moved: Vec<&str> =
        notes.iter().map(|n| n.path.trim_end_matches(".md")).filter(|p| name(p) == wanted).take(3).collect();
    if !moved.is_empty() {
        return Some(format!("a note of that name: pg read {}", moved.join(", pg read ")));
    }
    let old = paths(project).into_iter().find(|p| name(p) == wanted)?;
    Some(format!("one of that name was taken out: pg read {old}"))
}

/// The words of `query` in a text: the start of a word is enough, as
/// endings differ from language to language.
fn held(words: &[String], text: &str) -> usize {
    let text = text.to_lowercase();
    words
        .iter()
        .filter(|w| {
            text.match_indices(w.as_str()).any(|(i, _)| !text[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
        })
        .count()
}

/// A line naming the archived note that holds the words of a search better
/// than every one of the `current` texts it found.
pub fn better<'a>(project: &Project, query: &str, current: impl Iterator<Item = &'a str>) -> Option<String> {
    let words = crate::search::query::words(query);
    if words.len() < FEWEST {
        return None;
    }
    let beat = current.map(|t| held(&words, t)).max().unwrap_or(0).max(FEWEST - 1).max(words.len() / 2);
    let (best, path) = paths(project)
        .into_iter()
        .filter_map(|p| Some((held(&words, &Note::parse(&text(project, &p)?).body), p)))
        .max_by_key(|(n, _)| *n)?;
    (best > beat).then(|| format!("in the archive, not in force: pg read {path} (it holds more of these words)"))
}
