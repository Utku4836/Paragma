//! Files pg works from that cannot be read: what is wrong, in one line each.
//! They used to look like "nothing is set up" or "no project is linked".

use crate::agents::short;
use crate::project::{Home, Project, plan};
use serde_json::Value;
use std::path::Path;

/// What is damaged, for the start of a conversation and for pg doctor.
/// Nothing when all is well.
pub fn lines(home: &Home, project: Option<&Project>) -> Vec<String> {
    let mut out = Vec::new();
    let links = home.projects_dir().join(".links");
    if let Some(why) = bad_json(&links) {
        out.push(format!(
            "the list of linked folders cannot be read ({why}): each project's folder again: pg link <folder> -p <project>; the old list is kept beside it"
        ));
    }
    for (agent, file) in crate::upgrade::places(home).hooks {
        if let Some(why) = bad_json(&file) {
            out.push(format!(
                "{agent} gets no notes by itself: {} {why}; mend it, then pg setup {agent}",
                short(&file)
            ));
        }
    }
    if let Some(p) = project {
        out.extend(project_note(p));
    }
    out
}

/// What is wrong with a file that is to hold JSON; None: nothing, or it is
/// not there.
pub fn bad_json(file: &Path) -> Option<String> {
    if file.extension().is_some_and(|e| e == "js") {
        return None; // a plugin of pg's own, no settings
    }
    let bytes = std::fs::read(file).ok()?;
    let Ok(text) = std::str::from_utf8(&bytes) else { return Some("is not UTF-8 text".into()) };
    if text.trim().is_empty() {
        return None;
    }
    let e = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).err()?;
    Some(format!("is not valid JSON (line {} column {})", e.line(), e.column()))
}

/// A project's own note that lost its head: its goal and steps would read as
/// "none".
fn project_note(p: &Project) -> Option<String> {
    let file = p.note_file(plan::FILE);
    let bytes = std::fs::read(&file).ok()?;
    let why = match std::str::from_utf8(&bytes) {
        Err(_) => "is not UTF-8 text",
        Ok(t) if t.trim().is_empty() => "is empty",
        Ok(t) if t.starts_with("---") && crate::note::Note::parse(t).props.iter().next().is_none() => {
            "has properties that cannot be read"
        }
        Ok(_) => return None,
    };
    Some(format!(
        "{} {why}, so the goal and steps are not shown: pg undo --list has its earlier states",
        file.display()
    ))
}
