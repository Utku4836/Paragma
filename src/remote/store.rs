//! A scoped, revisioned memory provider. Neither a checkout path nor a CLI
//! command appears in this interface. Adapters must honour the same compare-
//! and-set and idempotency semantics, including across process restarts.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

pub const MAX_NOTE_BYTES: usize = 128 * 1024;
const MAX_PAGE: u32 = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Project(u64),
    User(u64),
}

impl Scope {
    fn key(&self) -> String {
        match self {
            Self::Project(id) => format!("project:{id}"),
            Self::User(id) => format!("user:{id}"),
        }
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Project(id) | Self::User(id) => *id > 0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub path: String,
    pub markdown: String,
    pub revision: i64,
    pub digest: String,
    pub updated_at: i64,
}

impl Record {
    pub fn verify(&self) -> Result<()> {
        checked_note(&self.path, &self.markdown)?;
        ensure!(self.revision > 0 && self.updated_at > 0, "invalid record revision");
        ensure!(digest(self.markdown.as_bytes()) == self.digest, "record digest does not match");
        Ok(())
    }
}

#[derive(Deserialize, Serialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Mutation {
    pub operation: String,
    pub path: String,
    pub expected_revision: i64,
    pub markdown: String,
}

impl Mutation {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            (16..=96).contains(&self.operation.len())
                && self.operation.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
            "invalid operation identifier"
        );
        ensure!(self.expected_revision >= 0, "invalid expected revision");
        checked_note(&self.path, &self.markdown)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Put {
    Written { revision: i64, digest: String },
    Conflict { current_revision: i64 },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub through: i64,
    pub more: bool,
    pub records: Vec<Record>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub revision: i64,
    pub last_synced_at: Option<i64>,
    pub brief_revision: i64,
    pub brief_digest: Option<String>,
}

pub trait Provider {
    fn summary(&self, scope: &Scope) -> Result<Summary> {
        let newest = self.recent(scope, 1)?.first().map(|note| note.updated_at);
        let brief = if matches!(scope, Scope::Project(_)) { self.read(scope, super::policy::BRIEF)? } else { None };
        Ok(Summary {
            revision: self.head(scope)?,
            last_synced_at: newest,
            brief_revision: brief.as_ref().map_or(0, |r| r.revision),
            brief_digest: brief.map(|r| r.digest),
        })
    }
    fn head(&self, scope: &Scope) -> Result<i64>;
    fn read(&self, scope: &Scope, path: &str) -> Result<Option<Record>>;
    /// Bounded original reads; adapters may share one immutable provider index.
    fn read_many(&self, scope: &Scope, keys: &[String]) -> Result<Vec<Option<Record>>> {
        ensure!(
            keys.len() <= super::file_exchange::ORIGINAL_LIMIT.div_ceil(super::file_exchange::CHUNK_SIZE),
            "too many requested file parts"
        );
        keys.iter().map(|k| self.read(scope, k)).collect()
    }
    fn work_snapshot(&self, scope: &Scope) -> Result<(Summary, Option<Record>)>;
    fn page(&self, scope: &Scope, after: i64, limit: u32) -> Result<Page>;
    fn recent(&self, scope: &Scope, limit: u32) -> Result<Vec<Record>>;
    fn put(&mut self, scope: &Scope, mutation: &Mutation) -> Result<Put>;
}

pub fn path_key(path: &str) -> Result<String> {
    ensure!((1..=384).contains(&path.len()) && path.ends_with(".md"), "a scoped Markdown note path is required");
    let mut components = 0;
    for s in path.strip_suffix(".md").unwrap_or_default().split('/') {
        components += 1;
        crate::project::check_name(s)?;
        ensure!(
            s.len() <= 96
                && !s.ends_with('.')
                && !s.contains('%')
                && !s.contains('\u{202e}')
                && !s.contains('\u{202d}')
                && !windows_device(s.split('.').next().unwrap_or_default()),
            "invalid portable note path"
        );
    }
    ensure!(components <= 9, "note path is too deep");
    let folded = crate::project::personal::fold(path);
    if folded != path {
        ensure!(folded.split('/').count() == components, "ambiguous portable note path");
        for s in folded.strip_suffix(".md").context("normalized file extension is invalid")?.split('/') {
            crate::project::check_name(s)?;
            ensure!(
                !s.ends_with('.') && !s.contains('%') && !windows_device(s.split('.').next().unwrap_or_default()),
                "ambiguous portable note path"
            );
        }
    }
    Ok(folded)
}

fn windows_device(name: &str) -> bool {
    let upper = name.trim_end().to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].into_iter().any(|prefix| {
            upper
                .strip_prefix(prefix)
                .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
        })
}

fn checked_note(path: &str, markdown: &str) -> Result<()> {
    path_key(path)?;
    ensure!(
        markdown.len() <= MAX_NOTE_BYTES
            && !markdown.trim().is_empty()
            && !markdown.chars().any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r')),
        "the record must be a nonempty bounded plain Markdown note"
    );
    ensure!(crate::record::secrets::mask(markdown).1.is_empty(), "recognizable credentials are not syncable");
    Ok(())
}

fn digest(bytes: &[u8]) -> String {
    crate::project::files::digest(bytes)
}

/// Durable fixture/server cache for the provider contract. Connection lives
/// on the calling worker, not shared across unrelated request threads.
pub struct Sqlite(Connection);

impl Sqlite {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS scoped_notes (
               scope TEXT NOT NULL, path_key TEXT NOT NULL, path TEXT NOT NULL,
               markdown TEXT NOT NULL, revision INTEGER NOT NULL, digest TEXT NOT NULL, updated_at INTEGER NOT NULL,
               PRIMARY KEY (scope, path_key), UNIQUE (scope, revision)
             );
             CREATE TABLE IF NOT EXISTS scope_revision (scope TEXT PRIMARY KEY, head INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS operations (
               scope TEXT NOT NULL, operation TEXT NOT NULL, request_digest TEXT NOT NULL,
               revision INTEGER NOT NULL, digest TEXT NOT NULL,
               PRIMARY KEY (scope, operation)
             );",
        )?;
        Ok(Self(conn))
    }

    fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Record> {
        Ok(Record {
            path: row.get(0)?,
            markdown: row.get(1)?,
            revision: row.get(2)?,
            digest: row.get(3)?,
            updated_at: row.get(4)?,
        })
    }
}

impl Provider for Sqlite {
    fn head(&self, scope: &Scope) -> Result<i64> {
        ensure!(scope.valid(), "invalid memory scope");
        Ok(self
            .0
            .query_row("SELECT head FROM scope_revision WHERE scope=?", [scope.key()], |r| r.get(0))
            .optional()?
            .unwrap_or(0))
    }

    fn read(&self, scope: &Scope, path: &str) -> Result<Option<Record>> {
        ensure!(scope.valid(), "invalid memory scope");
        let result = self
            .0
            .query_row(
                "SELECT path, markdown, revision, digest, updated_at FROM scoped_notes WHERE scope=? AND path_key=?",
                params![scope.key(), path_key(path)?],
                Self::row,
            )
            .optional()?;
        if let Some(record) = &result {
            record.verify()?;
        }
        Ok(result)
    }

    fn work_snapshot(&self, scope: &Scope) -> Result<(Summary, Option<Record>)> {
        ensure!(matches!(scope, Scope::Project(_)), "invalid work scope");
        // Both reads use the same SQLite read transaction.
        let tx = self.0.unchecked_transaction()?;
        let brief = self.read(scope, super::policy::BRIEF)?;
        let summary = self.summary(scope)?;
        tx.commit()?;
        Ok((summary, brief))
    }

    fn page(&self, scope: &Scope, after: i64, limit: u32) -> Result<Page> {
        ensure!(after >= 0 && after <= self.head(scope)?, "unknown sync cursor; reconcile before continuing");
        let limit = limit.clamp(1, MAX_PAGE);
        let mut q = self.0.prepare(
            "SELECT path, markdown, revision, digest, updated_at FROM scoped_notes WHERE scope=? AND revision>? ORDER BY revision LIMIT ?",
        )?;
        let mut rows =
            q.query_map(params![scope.key(), after, limit + 1], Self::row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        for note in &rows {
            note.verify()?;
        }
        Ok(Page { through: rows.last().map_or(after, |note| note.revision), more, records: rows })
    }

    fn recent(&self, scope: &Scope, limit: u32) -> Result<Vec<Record>> {
        ensure!(scope.valid(), "invalid memory scope");
        let mut q = self.0.prepare(
            "SELECT path, markdown, revision, digest, updated_at FROM scoped_notes WHERE scope=? ORDER BY revision DESC LIMIT ?",
        )?;
        let rows = q
            .query_map(params![scope.key(), limit.clamp(1, MAX_PAGE)], Self::row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for note in &rows {
            note.verify()?;
        }
        Ok(rows)
    }

    fn put(&mut self, scope: &Scope, mutation: &Mutation) -> Result<Put> {
        ensure!(scope.valid(), "invalid memory scope");
        mutation.validate()?;
        let identity = scope.key();
        let key = path_key(&mutation.path)?;
        let content_digest = digest(mutation.markdown.as_bytes());
        let request_digest = digest(&serde_json::to_vec(mutation)?);
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((recorded, revision, digest)) = tx
            .query_row(
                "SELECT request_digest, revision, digest FROM operations WHERE scope=? AND operation=?",
                params![identity, mutation.operation],
                |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
        {
            ensure!(request_digest == recorded, "operation identifier was used for a different write");
            return Ok(Put::Written { revision, digest });
        }
        let current = tx
            .query_row(
                "SELECT path, revision FROM scoped_notes WHERE scope=? AND path_key=?",
                params![identity, key],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?;
        let current_revision = current.as_ref().map_or(0, |(_, revision)| *revision);
        if current_revision != mutation.expected_revision {
            return Ok(Put::Conflict { current_revision });
        }
        // Alternate spelling refers to the same checked identity. Keep the
        // original provider display path rather than silently renaming it.
        let display = current.as_ref().map_or(mutation.path.as_str(), |(path, _)| path.as_str());
        let head: i64 = tx.query_row(
            "INSERT INTO scope_revision(scope,head) VALUES(?,1) ON CONFLICT(scope) DO UPDATE SET head=head+1 RETURNING head",
            [&identity], |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO scoped_notes(scope,path_key,path,markdown,revision,digest,updated_at) VALUES(?,?,?,?,?,?,?)
             ON CONFLICT(scope,path_key) DO UPDATE SET markdown=excluded.markdown, revision=excluded.revision, digest=excluded.digest, updated_at=excluded.updated_at",
            params![identity, key, display, mutation.markdown, head, content_digest, crate::output::now()],
        )?;
        tx.execute(
            "INSERT INTO operations(scope,operation,request_digest,revision,digest) VALUES(?,?,?,?,?)",
            params![identity, mutation.operation, request_digest, head, content_digest],
        )?;
        tx.commit()?;
        Ok(Put::Written { revision: head, digest: content_digest })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(operation: &str, path: &str, version: i64, markdown: &str) -> Mutation {
        Mutation {
            operation: format!("synthetic-note-{operation}"),
            path: path.into(),
            expected_revision: version,
            markdown: markdown.into(),
        }
    }

    #[test]
    fn acknowledged_write_is_idempotent_across_reopen_and_keeps_conflicting_draft() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.sqlite");
        let p = Scope::Project(42);
        let first = add("a1", "notes/bridge.md", 0, "# Harbor\nKeep the western ramp open.");
        let replay = Sqlite::open(&path).unwrap().put(&p, &first).unwrap();
        let mut db = Sqlite::open(&path).unwrap();
        assert_eq!(db.put(&p, &first).unwrap(), replay);
        let proposal = add("a2", "notes/bridge.md", 0, "# Harbor\nKeep the eastern ramp open.");
        assert_eq!(db.put(&p, &proposal).unwrap(), Put::Conflict { current_revision: 1 });
        assert_eq!(db.head(&p).unwrap(), 1);
        assert_eq!(db.read(&p, &first.path).unwrap().unwrap().markdown, first.markdown);
        assert!(proposal.markdown.contains("eastern"));
        assert!(db.put(&p, &add("a1", &first.path, 1, "A different record.")).is_err());
    }

    #[test]
    fn sqlite_keeps_the_first_display_spelling_and_checks_the_shared_revision() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Sqlite::open(&dir.path().join("sync.sqlite")).unwrap();
        let project = Scope::Project(42);
        let original = add("original-case", "Notes/Quay.md", 0, "First quay update.");
        let edit = add("later-case", "notes/quay.md", 1, "Later quay update.");
        let stale = add("stale-case", &edit.path, 0, "Another initial quay note.");
        assert!(matches!(db.put(&project, &original).unwrap(), Put::Written { revision: 1, .. }));
        assert_eq!(db.put(&project, &stale).unwrap(), Put::Conflict { current_revision: 1 });
        let result = db.put(&project, &edit).unwrap();
        assert!(matches!(result, Put::Written { revision: 2, .. }));
        assert_eq!(db.put(&project, &edit).unwrap(), result);
        assert_eq!(db.head(&project).unwrap(), 2);
        let page = db.page(&project, 0, 8).unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].path, original.path);
        assert_eq!(db.read(&project, &edit.path).unwrap().unwrap().markdown, edit.markdown);
    }

    #[test]
    fn changes_are_scoped_and_resume_after_a_bounded_page() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Sqlite::open(&dir.path().join("sync.sqlite")).unwrap();
        let project = Scope::Project(42);
        let user = Scope::User(42);
        for id in 1..=3 {
            db.put(&project, &add(&id.to_string(), &format!("notes/part-{id}.md"), 0, "# Wharf\nWork in progress."))
                .unwrap();
        }
        db.put(&user, &add("1", "notes/part-1.md", 0, "Prefer written status updates.")).unwrap();
        let one = db.page(&project, 0, 2).unwrap();
        assert_eq!((one.through, one.more, one.records.len()), (2, true, 2));
        let two = db.page(&project, one.through, 2).unwrap();
        assert_eq!((two.through, two.more, two.records.len()), (3, false, 1));
        assert!(db.page(&user, two.through, 2).is_err());
        assert_eq!(db.recent(&user, 4).unwrap()[0].markdown, "Prefer written status updates.");
        assert!(db.read(&Scope::User(43), "notes/part-1.md").unwrap().is_none());
    }
}
