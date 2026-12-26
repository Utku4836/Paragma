//! What a path or id given to `mv` and `rm` names: a note, a rule, a
//! folder or a whole project.

use super::{Context, NOT_FOUND, USAGE, fail, read};
use crate::project::Project;
use crate::safe::Inside;
use anyhow::Result;

pub enum Target {
    Note { project: Project, rel: String },
    Rule { project: Project, rel: String, id: String },
    Folder { project: Project, rel: String },
    Project(Project),
}

/// What `given` names; `command` ("rm", "mv") for what to say when it names
/// two things.
pub fn resolve(cx: &Context, given: &str, command: &str) -> Result<Target> {
    let typed = given.trim().replace('\\', "/");
    let s = typed.trim_matches('/');
    if is_id(s.rsplit(':').next().unwrap_or(s)) {
        let (project, row) = read::locate(cx, s)?;
        let id = s.rsplit(':').next().unwrap_or(s).to_string();
        let rel = checked(&project, &row.path)?.rel;
        return Ok(if row.id != id && id.starts_with('r') {
            Target::Rule { project, rel, id }
        } else {
            Target::Note { project, rel }
        });
    }
    // a path that leads out names nothing here, whatever it finds
    let parts: Vec<&str> = s.split('/').collect();
    let out = parts.iter().any(|p| !p.is_empty() && p.trim_end_matches([' ', '.']).is_empty());
    if out || s.is_empty() {
        return Err(fail(USAGE, format!("{given:?} is not a path in memory: \".\" and \"..\" are refused")));
    }
    let folder_only = typed.ends_with('/');
    if let Some(p) = &cx.project
        && let Some(t) = inside(p, s, folder_only, command)?
    {
        return Ok(t);
    }
    let (first, rest) = s.split_once('/').unwrap_or((s, ""));
    if let Some(p) = cx.home.project(first) {
        if rest.is_empty() {
            return Ok(Target::Project(p));
        }
        if let Some(t) = inside(&p, rest, folder_only, command)? {
            return Ok(t);
        }
    }
    Err(fail(NOT_FOUND, format!("nothing called {given:?} (pg ls shows what is where)")))
}

fn checked(project: &Project, rel: &str) -> Result<Inside> {
    Inside::new(project, rel).map_err(|e| fail(USAGE, e.to_string()))
}

/// A note or folder at `rel` in the project.
fn inside(p: &Project, rel: &str, folder_only: bool, command: &str) -> Result<Option<Target>> {
    if p.dir.join(rel).symlink_metadata().is_err() && p.note_file(rel).symlink_metadata().is_err() {
        return Ok(None);
    }
    let at = checked(p, rel)?;
    let file = p.note_file(&at.rel);
    let note = !folder_only && file.is_file();
    if at.path.is_dir() {
        if note && !rel.ends_with(".md") {
            let rel = &at.rel;
            return Err(fail(
                USAGE,
                format!("{rel} is both a note and a folder: pg {command} {rel}.md, or pg {command} {rel}/"),
            ));
        }
        return Ok(Some(Target::Folder { project: p.clone(), rel: at.rel }));
    }
    Ok(note.then(|| Target::Note { project: p.clone(), rel: p.rel(&file) }))
}

/// e45, r3, d7, n88, p1.
fn is_id(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('r' | 'd' | 'e' | 'n' | 'p')) && s.len() > 1 && c.all(|c| c.is_ascii_digit())
}
