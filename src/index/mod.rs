//! The project's search index (`.pg/index.db`): the notes, their pieces
//! with full-text and meaning vectors. Everything in it comes from the
//! note files, so it can be deleted at any time and is rebuilt.

mod edit;
mod file_scope;
mod sync;

pub(crate) use edit::{NoteGuard, update_note_selected};
pub use edit::{update_note, update_note_checked};

use crate::note::Kind;
use crate::project::Project;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;

/// Bumped whenever the tables change; an index of another version, or
/// built with another model, is rebuilt.
const SCHEMA_VERSION: &str = "1";

const SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE notes(
    path TEXT PRIMARY KEY,
    id TEXT,
    kind TEXT,
    title TEXT,
    status TEXT,
    mtime INTEGER,
    size INTEGER,
    has_decision INTEGER,
    props TEXT
);
CREATE INDEX notes_id ON notes(id);
CREATE TABLE chunks(
    rowid INTEGER PRIMARY KEY,
    path TEXT,
    ref TEXT,
    kind TEXT,
    title TEXT,
    heading TEXT,
    text TEXT,
    vec BLOB
);
CREATE INDEX chunks_path ON chunks(path);
CREATE INDEX chunks_ref ON chunks(ref);
CREATE VIRTUAL TABLE chunks_fts USING fts5(title, heading, text, tokenize = 'unicode61 remove_diacritics 2');
CREATE TABLE IF NOT EXISTS arrived(path TEXT PRIMARY KEY, at INTEGER NOT NULL, gone INTEGER NOT NULL DEFAULT 0);
";

pub struct Index {
    pub db: Connection,
}

/// A note as the index knows it.
#[derive(Clone, Debug)]
pub struct NoteRow {
    pub path: String,
    pub id: String,
    pub kind: Kind,
}

/// A note's properties as the index keeps them (JSON).
#[derive(Clone, Debug)]
pub struct NoteProps {
    pub id: String,
    pub path: String,
    pub props: serde_json::Value,
    /// When the file last changed, seconds since the epoch.
    pub changed: i64,
}

/// A piece of a note: a whole short note, a section, or a rule.
#[derive(Clone, Debug)]
pub struct Piece {
    pub id: String,
    pub path: String,
    pub text: String,
}

impl Index {
    /// Opens the index, creating or rebuilding it when needed, and brings it
    /// up to date with the note files.
    pub fn open(project: &Project) -> Result<Index> {
        crate::db::open_or_renew(&project.index_path(), |db| {
            let mut index = Index { db };
            index.ensure_schema()?;
            index.ensure_file_scope(project)?;
            index.sync(project)?;
            Ok(index)
        })
    }

    fn ensure_schema(&mut self) -> Result<()> {
        let version = |db: &Connection| -> Option<String> {
            db.query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| r.get(0)).ok()
        };
        let wanted = format!("{SCHEMA_VERSION}/{}", crate::embed::fingerprint());
        if version(&self.db).as_deref() == Some(wanted.as_str()) {
            // Old writers insert NULL (unknown). Add only a nullable column:
            // do not read Markdown or rebuild model vectors on upgrade.
            if self.db.prepare("SELECT has_decision FROM notes LIMIT 0").is_err() {
                let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                if tx.prepare("SELECT has_decision FROM notes LIMIT 0").is_err() {
                    tx.execute_batch("ALTER TABLE notes ADD COLUMN has_decision INTEGER")?;
                }
                tx.commit()?;
            }
            // pieces by their id: what a conversation was shown (versions);
            // notes changed from elsewhere (index/sync.rs)
            self.db.execute_batch(
                "CREATE INDEX IF NOT EXISTS chunks_ref ON chunks(ref);
                 CREATE TABLE IF NOT EXISTS arrived(path TEXT PRIMARY KEY, at INTEGER NOT NULL, gone INTEGER NOT NULL DEFAULT 0);",
            )?;
            return Ok(());
        }
        // one process builds it; the others wait for the write lock and find it done
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if version(&tx).as_deref() != Some(wanted.as_str()) {
            // the highest ids ever given stay: no other file has them
            let given: Vec<(String, String)> = tx
                .prepare("SELECT key, value FROM meta WHERE key LIKE 'maxid:%'")
                .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
                .unwrap_or_default();
            tx.execute_batch(
                "DROP TABLE IF EXISTS meta; DROP TABLE IF EXISTS notes; DROP TABLE IF EXISTS chunks; DROP TABLE IF EXISTS chunks_fts;",
            )?;
            tx.execute_batch(SCHEMA)?;
            tx.execute("INSERT INTO meta(key, value) VALUES ('schema', ?1)", [&wanted])?;
            for (key, value) in given {
                tx.execute("INSERT INTO meta(key, value) VALUES (?1, ?2)", [key, value])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Notes changed from elsewhere (another computer, an editor) since a
    /// time: path, and whether it was taken out.
    pub fn arrived_since(&self, since: i64) -> Result<Vec<(String, bool)>> {
        // the same second as `since` counts: a sync right after a handoff
        let mut st = self.db.prepare("SELECT path, gone FROM arrived WHERE at >= ?1 ORDER BY at DESC, path")?;
        let rows = st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn notes(&self) -> Result<Vec<NoteRow>> {
        let mut st = self.db.prepare("SELECT path, id, kind FROM notes ORDER BY path")?;
        let rows = st.query_map([], row_to_note)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Narrow the code-drift pass to possible references without decoding
    /// thousands of unrelated JSON objects. The index writer serialises
    /// these ASCII keys literally. Read the matching notes' current properties
    /// separately: a symbol rename may update them during the pass.
    pub fn code_candidates(&self) -> Result<Vec<NoteRow>> {
        let mut st = self.db.prepare(
            r#"SELECT path, id, kind FROM notes
               WHERE instr(props, '"code_state"') OR instr(props, '"commit"')
               ORDER BY path"#,
        )?;
        Ok(st.query_map([], row_to_note)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn note_by_path(&self, path: &str) -> Result<Option<NoteRow>> {
        Ok(self.db.query_row("SELECT path, id, kind FROM notes WHERE path = ?1", [path], row_to_note).optional()?)
    }

    /// The note with this id, or the note holding the rule with this id.
    pub fn note_by_ref(&self, id: &str) -> Result<Option<NoteRow>> {
        let path: Option<String> = self
            .db
            .query_row(
                "SELECT path FROM notes WHERE id = ?1 UNION SELECT path FROM chunks WHERE ref = ?1 LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        match path {
            Some(p) => self.note_by_path(&p),
            None => Ok(None),
        }
    }

    /// Each note's or rule's version: a number that changes with its text
    /// or its status. What a conversation was shown of it is current while
    /// the version is the same. A ref memory does not have is left out.
    pub fn versions<'a>(&self, refs: impl IntoIterator<Item = &'a str>) -> Result<HashMap<String, i64>> {
        let mut st = self.db.prepare_cached(
            "SELECT c.text, n.status FROM chunks c JOIN notes n ON n.path = c.path WHERE c.ref = ?1 ORDER BY c.rowid",
        )?;
        let mut out = HashMap::new();
        for r in refs {
            let mut text = String::new();
            for row in st.query_map([r], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))? {
                let (t, status) = row?;
                // the hash leaves out spacing: '|' keeps the parts apart
                if text.is_empty() {
                    text.push_str(status.as_deref().unwrap_or(""));
                    text.push('|');
                }
                text.push_str(&t);
                text.push('|');
            }
            if !text.is_empty() {
                out.insert(r.to_string(), crate::code::parse::hash(&text) as i64);
            }
        }
        Ok(out)
    }

    /// Every piece of a kind: what a new record is compared with.
    /// The pieces of a kind that hold now (not those replaced).
    pub fn pieces_of(&self, kind: Kind) -> Result<Vec<Piece>> {
        let mut st = self.db.prepare(
            "SELECT c.ref, c.path, c.text FROM chunks c JOIN notes n ON n.path = c.path
             WHERE c.kind = ?1 AND COALESCE(n.status, '') != 'superseded'",
        )?;
        let rows = st
            .query_map([kind.as_str()], |r| Ok(Piece { id: r.get(0)?, path: r.get(1)?, text: r.get(2)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The error note with this signature.
    pub fn error_with_signature(&self, signature: &str) -> Result<Option<NoteRow>> {
        Ok(self
            .db
            .query_row(
                "SELECT path, id, kind FROM notes WHERE kind = 'error' AND json_extract(props, '$.signature') = ?1",
                [signature],
                row_to_note,
            )
            .optional()?)
    }

    /// Notes pg archived for being unused (status: archived; still read and
    /// found, weighed less): id, path. Those taken out to `.archive/` are
    /// not in the index.
    pub fn archived(&self) -> Result<Vec<(String, String)>> {
        let mut st =
            self.db.prepare("SELECT id, path FROM notes WHERE id IS NOT NULL AND status = 'archived' ORDER BY path")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every note of a kind that has an id, with its properties.
    pub fn notes_of(&self, kind: Kind) -> Result<Vec<NoteProps>> {
        let mut st = self.db.prepare("SELECT id, path, props, mtime FROM notes WHERE kind = ?1 AND id IS NOT NULL")?;
        Self::decode_notes(&mut st, [kind.as_str()])
    }

    /// Only properties that could contain the given string as a key or a
    /// value. Escaped JSON could spell it differently, so keep any row with
    /// a backslash. The caller still parses and checks the actual property.
    pub fn notes_with_literal(&self, kind: Kind, literal: &str) -> Result<Vec<NoteProps>> {
        let mut st = self.db.prepare(
            "SELECT id, path, props, mtime FROM notes WHERE kind = ?1 AND id IS NOT NULL
             AND (instr(props, ?2) > 0 OR instr(props, char(92)) > 0)",
        )?;
        Self::decode_notes(&mut st, params![kind.as_str(), serde_json::to_string(literal)?])
    }

    fn decode_notes(st: &mut rusqlite::Statement<'_>, args: impl rusqlite::Params) -> Result<Vec<NoteProps>> {
        let rows = st
            .query_map(args, |r| {
                Ok(NoteProps {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    props: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                    changed: r.get::<_, i64>(3)? / 1_000_000_000,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// A note's properties as JSON (Null when it has none).
    pub fn props_at(&self, path: &str) -> serde_json::Value {
        self.db
            .query_row("SELECT props FROM notes WHERE path = ?1", [path], |r| r.get::<_, String>(0))
            .ok()
            .and_then(|p| serde_json::from_str(&p).ok())
            .unwrap_or_default()
    }

    /// The next free id of a kind: n1, n2, ...
    pub fn next_id(&self, kind: Kind) -> Result<String> {
        let prefix = kind.id_prefix();
        let mut st =
            self.db.prepare("SELECT id FROM notes WHERE id LIKE ?1 UNION SELECT ref FROM chunks WHERE ref LIKE ?1")?;
        let max = st
            .query_map([format!("{prefix}%")], |r| r.get::<_, String>(0))?
            .flatten()
            .filter_map(|id| id[1..].parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        // the highest id ever given: one taken out (pg rm) is not given again,
        // so a handoff naming it stays clear
        let key = format!("maxid:{prefix}");
        let given: u64 = self
            .db
            .query_row("SELECT value FROM meta WHERE key = ?1", [&key], |r| r.get::<_, String>(0))
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let next = max.max(given) + 1;
        let _ =
            self.db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)", params![key, next.to_string()]);
        Ok(format!("{prefix}{next}"))
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db.query_row(sql, [], |r| r.get(0)).unwrap_or(0)
    }

    /// Indexes one note file now, for a write that must be visible to the
    /// next command at once.
    pub fn refresh(&mut self, project: &Project, rel: &str) -> Result<()> {
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        sync::reindex_file(&tx, project, rel)?;
        tx.commit()?;
        Ok(())
    }

    /// Keep the same arrival evidence as a normal sync without walking
    /// the entire project again for each received note.
    pub(crate) fn refresh_received(
        &mut self,
        project: &Project,
        rel: &str,
        expected: &str,
        arrival: bool,
        load: impl FnOnce() -> Result<Option<(String, std::fs::Metadata)>>,
    ) -> Result<()> {
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing = arrival && tx.query_row("SELECT EXISTS (SELECT 1 FROM notes)", [], |r| r.get::<_, bool>(0))?;
        sync::reindex_received(&tx, project, rel, expected, load)?;
        if existing {
            tx.execute(
                "INSERT INTO arrived(path, at, gone) VALUES (?1, ?2, 0)
                 ON CONFLICT(path) DO UPDATE SET at = ?2, gone = 0",
                params![rel, crate::output::now()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn rebuild(&mut self, project: &Project) -> Result<()> {
        self.db.execute("DELETE FROM meta WHERE key = 'schema'", params![])?;
        self.ensure_schema()?;
        self.ensure_file_scope(project)?;
        self.sync(project)
    }
}

fn row_to_note(r: &rusqlite::Row) -> rusqlite::Result<NoteRow> {
    Ok(NoteRow {
        path: r.get(0)?,
        id: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        kind: Kind::parse(&r.get::<_, String>(2)?),
    })
}

#[cfg(test)]
mod literal_filter {
    use super::*;

    #[test]
    fn escaped_keys_and_values_are_not_lost() -> Result<()> {
        let index = Index { db: Connection::open_in_memory()? };
        index.db.execute_batch(SCHEMA)?;
        for (i, props) in [
            r#"{"status":"active","title":"nothing due"}"#,
            r#"{"status":"draft","due":"2026-12-01"}"#,
            r#"{"status":"dr\u0061ft","d\u0075e":"2026-12-02"}"#,
            r#"{"title":"context: \"due\""}"#,
            r#"{"status":"archived","due":null}"#,
            "invalid JSON",
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("e{i}");
            index.db.execute(
                "INSERT INTO notes(path,id,kind,props,mtime) VALUES (?1,?2,'error',?3,10)",
                params![format!("{id}.md"), id, props],
            )?;
        }
        for (literal, key) in [("due", "due"), ("draft", "status")] {
            let select = |notes: Vec<NoteProps>| {
                notes
                    .into_iter()
                    .filter_map(|n| {
                        let text = n.props[key].as_str()?;
                        (key == "due" || text == "draft").then(|| (n.id, n.path, text.to_owned(), n.changed))
                    })
                    .collect::<Vec<_>>()
            };
            let expected = select(index.notes_of(Kind::Error)?);
            assert_eq!(expected.len(), 2);
            assert_eq!(select(index.notes_with_literal(Kind::Error, literal)?), expected);
        }
        Ok(())
    }
}
