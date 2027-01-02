//! The project a conversation opened by name (`pg open shop`), for one held
//! in a folder of no project: its messages get that project's notes. On this
//! computer only.

use crate::output::now;
use crate::project::Home;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FILE: &str = "opened.json";
/// A conversation not opened again for this long is forgotten.
const DAYS: i64 = 30;

#[derive(Serialize, Deserialize)]
struct Opened {
    project: String,
    at: i64,
}

fn load(home: &Home) -> BTreeMap<String, Opened> {
    std::fs::read_to_string(home.root.join(FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// This conversation works on `project` from now on.
pub fn note(home: &Home, conversation: &str, project: &str) -> Result<()> {
    if conversation.is_empty() {
        return Ok(());
    }
    let _lock = {
        let file = crate::safe::lock_file(&home.root.join("opened.lock"))?;
        file.lock()?;
        file
    };
    let mut all = load(home);
    all.retain(|_, o| now() - o.at < DAYS * 86_400);
    all.insert(crate::project::files::digest(conversation.as_bytes()), Opened { project: project.into(), at: now() });
    crate::safe::write(&home.root.join(FILE), serde_json::to_string(&all)?.as_bytes())
}

/// The project a conversation opened last.
pub fn of(home: &Home, conversation: &str) -> Option<String> {
    load(home).remove(&crate::project::files::digest(conversation.as_bytes())).map(|o| o.project)
}
