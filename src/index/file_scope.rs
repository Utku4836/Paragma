//! Derived ownership of Markdown attachment payloads, including old cards.
//! Payloads beside legacy notes must not turn into ordinary notes at a
//! remote or cross-project boundary. Nothing is written into the notes.
use super::Index;
use crate::{
    note::Note,
    project::{Project, attach, personal::fold},
};
use anyhow::Result;
use rusqlite::{Transaction, params};
use std::collections::BTreeSet;

fn record_path(owner: &str, name: &str, explicit: Option<&str>) -> Option<String> {
    // Only paths that could be treated as ordinary Markdown matter here.
    let from_owner = || owner.rsplit_once('/').map_or_else(|| name.to_string(), |(dir, _)| format!("{dir}/{name}"));
    let path = explicit.map(str::to_string).unwrap_or_else(from_owner);
    (path.to_ascii_lowercase().ends_with(".md") && path.split('/').all(|p| crate::project::check_name(p).is_ok()))
        .then(|| fold(&path))
}
pub(super) fn owned(owner: &str, cards: &[attach::Card]) -> Vec<String> {
    let mut refs = BTreeSet::new();
    for card in cards {
        refs.extend(record_path(owner, &card.name, card.details.as_ref().and_then(|d| d.rel.as_deref())));
        for (name, _, _, hash) in &card.versions {
            refs.extend(record_path(
                owner,
                name,
                card.details.as_ref().and_then(|d| d.history.get(hash)).map(String::as_str),
            ));
        }
    }
    refs.into_iter().collect()
}
pub(super) fn store(tx: &Transaction, owner: &str, keys: &[String]) -> Result<()> {
    if !keys.is_empty() {
        let mut s = tx.prepare_cached("INSERT OR IGNORE INTO file_owners(owner,payload) VALUES (?1,?2)")?;
        for key in keys {
            s.execute(params![owner, key])?;
        }
    }
    Ok(())
}
impl Index {
    pub(super) fn ensure_file_scope(&mut self, p: &Project) -> Result<()> {
        let ready = |db: &rusqlite::Connection| {
            db.query_row("SELECT EXISTS(SELECT 1 FROM meta WHERE key='file_scope_v1')", [], |r| r.get::<_, bool>(0))
        };
        if ready(&self.db)? {
            return Ok(());
        }
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !ready(&tx)? {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS file_owners(owner TEXT NOT NULL,payload TEXT NOT NULL, PRIMARY KEY(owner,payload));CREATE INDEX IF NOT EXISTS file_owners_payload ON file_owners(payload);DELETE FROM file_owners;")?;
            // Existing indexes: typical owners are recognizable from stored
            // note chunks. Rule bodies are indexed by individual rule lines.
            let mut q=tx.prepare("SELECT DISTINCT path FROM chunks WHERE heading='Attachments' OR instr(text,'## Attachments')>0 UNION SELECT path FROM notes WHERE kind='rule'")?;
            let owners = q.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            drop(q);
            let root = p.dir.canonicalize()?;
            let boundary = crate::project::personal::ProjectBoundary::for_project(&root);
            for rel in owners {
                if !rel.split('/').all(|s| crate::project::check_name(s).is_ok()) {
                    continue;
                }
                let path = root.join(&rel);
                let Ok(actual) = path.canonicalize() else { continue };
                if actual != path || boundary.as_ref().is_some_and(|b| b.excludes(&actual)) {
                    continue;
                }
                if let Some(bytes) = crate::project::files::regular_note_bytes(&actual)? {
                    let card = Note::parse(std::str::from_utf8(&bytes)?);
                    store(&tx, &rel, &owned(&rel, &attach::cards(&card)))?;
                }
            }
            tx.execute("INSERT INTO meta(key,value) VALUES ('file_scope_v1','1')", [])?;
        }
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn is_markdown_attachment(&self, path: &str) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM file_owners WHERE payload=?1)", [fold(path)], |r| r.get(0))?)
    }
    pub(crate) fn markdown_attachments(&self) -> Result<BTreeSet<String>> {
        Ok(self
            .db
            .prepare("SELECT DISTINCT payload FROM file_owners")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
}
