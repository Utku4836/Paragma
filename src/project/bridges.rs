//! Bridges: a project that hears another one. `pg link --with api` in shop:
//! searches, hooks and known fixes in shop also bring api's notes and
//! skills, always as they are now, named "api:n3"; shop's own come first.
//! Kept in the project note (`bridges: [api]`), so every computer knows.
//! Nothing is copied, a bridge does not lead on to the other's bridges, and
//! neither `.env` files nor personal memory cross one.

use super::{Home, Project, files, plan};
use crate::note::{Kind, Note, Value};
use anyhow::Result;

const KEY: &str = "bridges";
/// Projects heard at most: each is one more search.
const HEARD: usize = 8;
/// What a note from over a bridge weighs beside the project's own.
pub const WEIGHT: f64 = 0.9;

fn names(project: &Project) -> Vec<String> {
    files::read_text(&project.note_file(plan::FILE)).map(|t| Note::parse(&t).props.list(KEY)).unwrap_or_default()
}

/// The projects this one hears, that are here.
pub fn heard(home: &Home, project: &Project) -> Vec<Project> {
    let mut out: Vec<Project> = Vec::new();
    for name in names(project) {
        if name != project.name
            && !out.iter().any(|p| p.name == name)
            && out.len() < HEARD
            && super::check_name(&name).is_ok()
            && let Some(p) = home.project(&name)
        {
            out.push(p);
        }
    }
    out
}

/// Projects that hear this one.
pub fn hearing(home: &Home, project: &Project) -> Vec<String> {
    home.projects().into_iter().filter(|p| names(p).contains(&project.name)).map(|p| p.name).collect()
}

/// Builds or takes down the bridge over which `project` hears `other`;
/// whether that changed anything.
pub fn set(project: &Project, other: &str, on: bool) -> Result<bool> {
    let (_, changed) = crate::index::update_note(project, plan::FILE, |n, exists, _| {
        if !exists {
            n.props.set_text("type", Kind::Project.as_str());
            n.props.set_text("title", project.name.clone());
        }
        let mut all = n.props.list(KEY);
        let had = all.iter().any(|b| b == other);
        if had == on {
            return Ok(false);
        }
        all.retain(|b| b != other);
        if on {
            all.push(other.to_string());
        }
        match all.is_empty() {
            true => drop(n.props.remove(KEY)),
            false => n.props.set(KEY, Value::List(all)),
        }
        Ok(true)
    })?;
    Ok(changed)
}
