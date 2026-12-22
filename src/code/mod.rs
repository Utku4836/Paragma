//! The code of the folders linked to a project (`.pg/code.db`): files and
//! their symbols, kept up to date like the notes index (only changed files
//! are read again, on every core), and derived only from the code, so it
//! can be deleted at any time.

pub mod files;
pub mod git;
pub mod lang;
pub mod notes;
pub mod parse;
pub mod ripple;
pub mod stale;
pub mod text;
pub mod work;

use crate::embed;
use crate::project::{Home, Project, personal::ProjectBoundary};
use crate::state::links::Links;
use anyhow::Result;
use lang::Lang;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Bumped whenever the tables, the parsing or the files read change
/// (4: files marked linguist-vendored or -generated are left out; 5: Rust
/// constants, statics and macros; 6: `new X()`, struct literals and
/// generic calls `f::<T>()` are calls; 8: exclude the active data tree;
/// 9: sources not in UTF-8; 10: vectors apart, for documented code).
const SCHEMA_VERSION: &str = "10";

const SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE files(
    folder TEXT,
    path TEXT,
    lang TEXT,
    mtime INTEGER,
    size INTEGER,
    PRIMARY KEY(folder, path)
);
CREATE TABLE symbols(
    rowid INTEGER PRIMARY KEY,
    folder TEXT,
    path TEXT,
    name TEXT,
    qualified TEXT,
    kind TEXT,
    start INTEGER,
    end INTEGER,
    signature TEXT,
    doc TEXT,
    calls TEXT,
    body_hash INTEGER,
    -- the vector of what its comment says (embed/store.rs); none without one
    key INTEGER
);
CREATE INDEX symbols_file ON symbols(folder, path);
CREATE INDEX symbols_name ON symbols(name);
";

/// Characters of a comment its vector is of.
const SAID: usize = 240;

/// A code folder linked to the project.
#[derive(Clone, Debug)]
pub struct Folder {
    /// As .links writes it.
    pub key: String,
    pub dir: PathBuf,
    /// Its last part: "shop-api".
    pub name: String,
}

pub struct CodeIndex {
    pub db: Connection,
    pub folders: Vec<Folder>,
    private: ProjectBoundary,
}

#[derive(Clone, Debug)]
pub struct Sym {
    pub folder: String,
    pub path: String,
    pub name: String,
    pub qualified: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub signature: String,
    pub doc: String,
    pub calls: Vec<String>,
    pub body_hash: u64,
}

/// A symbol that moved or was renamed: the same body under another name or
/// in another file.
#[derive(Clone, Debug)]
pub struct Rename {
    pub old_path: String,
    pub old: String,
    pub new_path: String,
    pub new: String,
}

/// The commit the project's code is at (its first git folder), to keep
/// with what is written about it.
pub fn head_commit(home: &Home, project: &Project) -> Option<String> {
    Links::load(home).folders_of(&project.name).iter().find_map(|f| git::head(std::path::Path::new(f)))
}

impl CodeIndex {
    /// The project's code index, brought up to date; None when no code
    /// folder is linked to the project. Renamed symbols found on the way
    /// are returned so notes can follow them.
    pub fn open(home: &Home, project: &Project) -> Result<Option<(CodeIndex, Vec<Rename>)>> {
        Self::open_for(home, project, false)
    }

    fn open_for(home: &Home, project: &Project, preview: bool) -> Result<Option<(CodeIndex, Vec<Rename>)>> {
        let folders: Vec<Folder> = Links::load(home)
            .folders_of(&project.name)
            .into_iter()
            .map(|key| {
                let dir = PathBuf::from(&key);
                let name = key.rsplit('/').next().unwrap_or(&key).to_string();
                Folder { key, dir, name }
            })
            .filter(|f| f.dir.is_dir())
            .collect();
        if folders.is_empty() {
            return Ok(None);
        }
        crate::db::open_or_renew(&project.meta_dir().join("code.db"), |db| {
            let mut index = CodeIndex { db, folders: folders.clone(), private: ProjectBoundary::new(&home.root) };
            index.ensure_schema()?;
            let renames = index.sync(preview)?;
            embed::store::after_sync(project, &index.db, true)?;
            index.folders.retain(|f| !index.private.data_path(&f.dir));
            Ok((!index.folders.is_empty()).then_some((index, renames)))
        })
    }

    /// The project's code index as it was last brought up to date, without
    /// looking for changes: for what may lag a little (documents in search).
    /// None when there is none yet.
    pub fn open_as_is(home: &Home, project: &Project) -> Result<Option<CodeIndex>> {
        let path = project.meta_dir().join("code.db");
        if !path.exists() {
            return Ok(None);
        }
        let folders: Vec<Folder> = Links::load(home)
            .folders_of(&project.name)
            .into_iter()
            .map(|key| {
                let dir = PathBuf::from(&key);
                let name = key.rsplit('/').next().unwrap_or(&key).to_string();
                Folder { key, dir, name }
            })
            .collect();
        let private = ProjectBoundary::new(&home.root);
        crate::db::open_or_renew(&path, |db| {
            // a damaged file shows here, not as a missing table
            db.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))?;
            let have: Option<String> =
                db.query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| r.get(0)).ok();
            let mut index = CodeIndex { db, folders: folders.clone(), private: private.clone() };
            let wanted = index.schema_key();
            // Never return old derived contents under a new scope policy.
            // Rebuild from normal project sources without touching a note.
            if have.as_deref() != Some(wanted.as_str()) {
                index.ensure_schema()?;
                index.sync(false)?;
            }
            index.folders.retain(|f| !index.private.data_path(&f.dir));
            Ok((!index.folders.is_empty()).then_some(index))
        })
    }

    fn schema_key(&self) -> String {
        format!("{SCHEMA_VERSION}/{}", self.private.source_scope_key())
    }

    fn ensure_schema(&mut self) -> Result<()> {
        let wanted = self.schema_key();
        let version = |db: &Connection| -> Option<String> {
            db.query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| r.get(0)).ok()
        };
        if version(&self.db).as_deref() == Some(wanted.as_str()) {
            return Ok(());
        }
        self.db.pragma_update(None, "secure_delete", "ON")?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if version(&tx).as_deref() != Some(wanted.as_str()) {
            tx.execute_batch("DROP TABLE IF EXISTS meta; DROP TABLE IF EXISTS files; DROP TABLE IF EXISTS symbols;")?;
            tx.execute_batch(SCHEMA)?;
            tx.execute_batch(embed::store::SCHEMA)?;
            tx.execute("INSERT INTO meta(key, value) VALUES ('schema', ?1)", [&wanted])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Reads again the files that changed since the last look.
    fn sync(&mut self, preview: bool) -> Result<Vec<Rename>> {
        let mut changed: Vec<Stale> = Vec::new(); // folder, path, now (None: gone)
        for f in &self.folders {
            let mut known: HashMap<String, (i64, u64)> = HashMap::new();
            let mut st = self.db.prepare("SELECT path, mtime, size FROM files WHERE folder = ?1")?;
            for r in
                st.query_map([&f.key], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))?
            {
                let (p, m, s) = r?;
                known.insert(p, (m, s as u64));
            }
            crate::output::mark("code: listing");
            let listed = if self.private.data_path(&f.dir) { Vec::new() } else { files::list(&f.dir) };
            crate::output::mark("code: listed");
            let mut parents = HashMap::new();
            for path in listed {
                let source = f.dir.join(&path);
                let Ok(meta) = std::fs::symlink_metadata(&source) else { continue };
                let managed = if meta.is_symlink() {
                    self.private.data_path(&source)
                } else if let Some(parent) = source.parent() {
                    *parents.entry(parent.to_path_buf()).or_insert_with(|| self.private.data_path(parent))
                } else {
                    true
                };
                if managed || self.private.excludes_with_metadata(&source, &meta) {
                    continue;
                }
                let meta = if meta.is_symlink() {
                    let Ok(resolved) = std::fs::metadata(&source) else { continue };
                    resolved
                } else {
                    meta
                };
                if meta.len() > files::MAX_SIZE {
                    continue;
                }
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos() as i64)
                    .unwrap_or(0);
                if known.remove(&path) != Some((mtime, meta.len())) {
                    changed.push((f.key.clone(), path, Some((mtime, meta.len()))));
                }
            }
            changed.extend(known.into_keys().map(|p| (f.key.clone(), p, None)));
        }
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        crate::output::mark("code: changed found");
        let parsed = parse_all(&self.folders, &changed, &self.private);
        let mut tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut removed: Vec<(String, String, String, i64)> = Vec::new(); // folder, path, qualified, hash
        for (folder, path, _) in &changed {
            let mut st =
                tx.prepare_cached("SELECT qualified, body_hash FROM symbols WHERE folder = ?1 AND path = ?2")?;
            for r in st.query_map(params![folder, path], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (q, h) = r?;
                removed.push((folder.clone(), path.clone(), q, h));
            }
            tx.execute("DELETE FROM symbols WHERE folder = ?1 AND path = ?2", params![folder, path])?;
            tx.execute("DELETE FROM files WHERE folder = ?1 AND path = ?2", params![folder, path])?;
        }
        let mut added: Vec<(String, String, String, i64)> = Vec::new();
        for ((folder, path, now), symbols) in changed.iter().zip(parsed) {
            let Some((mtime, size)) = now else { continue };
            let lang = Lang::of(path).map(Lang::name).unwrap_or("");
            tx.execute(
                "INSERT INTO files(folder, path, lang, mtime, size) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![folder, path, lang, mtime, *size as i64],
            )?;
            let mut insert = tx.prepare_cached(
                "INSERT INTO symbols(folder, path, name, qualified, kind, start, end, signature, doc, calls, body_hash, key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?;
            for (s, said) in symbols {
                let key = match said {
                    Some(text) => Some(embed::store::want(&tx, &text)?),
                    None => None,
                };
                insert.execute(params![
                    folder,
                    path,
                    s.name,
                    s.qualified,
                    s.kind,
                    s.start as i64,
                    s.end as i64,
                    s.signature,
                    s.doc,
                    s.calls.join(" "),
                    s.body_hash as i64,
                    key
                ])?;
                added.push((folder.clone(), path.clone(), s.qualified, s.body_hash as i64));
            }
        }
        if !preview {
            tx.commit()?;
            return Ok(renames(&removed, &added));
        }
        let found = renames(&removed, &added);
        if !found.is_empty() {
            // A maintenance report must not rewrite notes OR consume the
            // renames needed by the next normal open. Only this connection
            // sees the changes. Closing it rolls back SQLite's transaction.
            tx.set_drop_behavior(rusqlite::DropBehavior::Ignore);
        } else {
            tx.commit()?;
        }
        Ok(found)
    }

    pub(crate) fn excludes_source(&self, source: &Path) -> bool {
        self.private.excludes_checkout(source)
    }

    pub(crate) fn read_source(&self, source: &Path) -> std::io::Result<String> {
        if self.excludes_source(source) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "not a checkout source"));
        }
        crate::project::files::read_text(source)
    }

    pub(crate) fn changed(&self, folder: &Folder) -> git::Changed {
        git::changed(&folder.dir, &self.private)
    }

    pub(crate) fn allows_path(&self, folder: &str, rel: &str) -> bool {
        self.folders.iter().find(|f| f.key == folder).is_some_and(|f| !self.excludes_source(&f.dir.join(rel)))
    }

    /// How a file is called in output: its path, after its folder's name
    /// when the project has several folders.
    pub fn display(&self, folder: &str, path: &str) -> String {
        match self.folders.iter().find(|f| f.key == folder) {
            Some(f) if self.folders.len() > 1 => format!("{}/{path}", f.name),
            _ => path.to_string(),
        }
    }

    /// Every file: (folder, path, language).
    pub fn files(&self) -> Result<Vec<(String, String, String)>> {
        let mut st = self.db.prepare("SELECT folder, path, lang FROM files ORDER BY folder, path")?;
        let rows =
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// A file named by its path, its displayed path, or the end of its path
    /// (when only one file ends so): (folder, path).
    pub fn file(&self, given: &str) -> Result<Option<(String, String)>> {
        let given = given.trim().trim_start_matches("./").replace('\\', "/");
        // A display name can outrank a later literal match. Keep the
        // original sorted scan, borrowing SQLite strings and stopping at
        // the first exact match. A unique suffix is only a fallback.
        let mut st = self.db.prepare_cached("SELECT folder, path FROM files ORDER BY folder, path")?;
        let mut rows = st.query([])?;
        let mut whole = (None, false);
        let mut part = (None, false);
        while let Some(row) = rows.next()? {
            let folder = row.get_ref(0)?.as_str()?;
            let path = row.get_ref(1)?.as_str()?;
            if path == given || (given.ends_with(path) && self.display(folder, path) == given) {
                return Ok(Some((folder.to_string(), path.to_string())));
            }
            let Some(before) = path.strip_suffix(given.as_str()) else { continue };
            // "main.rs" is src/main.rs before it is src/domain.rs
            let (found, several) = if before.ends_with('/') { &mut whole } else { &mut part };
            *several |= found.is_some();
            found.get_or_insert_with(|| (folder.to_string(), path.to_string()));
        }
        Ok(match (whole, part) {
            ((Some(found), several), _) | ((None, _), (Some(found), several)) => (!several).then_some(found),
            _ => None,
        })
    }

    /// A file named in tool output: its path may be absolute or relative to
    /// somewhere else, so the longest end of it that names one file wins.
    /// A path that is in a code folder is that file or none: "tests/work.rs"
    /// that the index leaves out is not "src/code/work.rs" of the same name.
    pub fn locate(&self, file: &str) -> Result<Option<(String, String)>> {
        let given = file.trim().replace('\\', "/");
        for f in &self.folders {
            let dir = f.dir.to_string_lossy().replace('\\', "/");
            let dir = dir.trim_end_matches('/');
            let inside = given
                .strip_prefix(dir)
                .or_else(|| {
                    // Windows: the same folder in another case
                    (cfg!(windows) && given.to_lowercase().starts_with(&dir.to_lowercase()))
                        .then(|| given.get(dir.len()..).unwrap_or(""))
                })
                .filter(|rest| rest.starts_with('/'))
                .map(|rest| rest.trim_start_matches('/').to_string())
                .or_else(|| f.dir.join(&given).is_file().then(|| given.trim_start_matches("./").to_string()));
            if let Some(rel) = inside {
                // A path known to be inside a linked folder must match
                // its primary key exactly, or no file at all.
                let mut st =
                    self.db.prepare_cached("SELECT folder, path FROM files WHERE folder = ?1 AND path = ?2")?;
                return Ok(st.query_row(params![f.key, rel], |r| Ok((r.get(0)?, r.get(1)?))).optional()?);
            }
        }
        let parts: Vec<&str> = given.split('/').filter(|p| !p.is_empty()).collect();
        // down to the file name alone only when nothing more was given
        let last = if parts.len() > 1 { parts.len() - 1 } else { parts.len() };
        for skip in 0..last {
            if let Some(found) = self.file(&parts[skip..].join("/"))? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// The names of each file's top symbols (not methods, not impl blocks),
    /// for the map: (folder, path) -> names in order.
    pub fn top_names(&self) -> Result<HashMap<(String, String), Vec<String>>> {
        let mut st = self.db.prepare(
            "SELECT folder, path, name FROM symbols WHERE instr(qualified, '.') = 0 AND kind != 'impl' ORDER BY folder, path, start",
        )?;
        let mut out: HashMap<(String, String), Vec<String>> = HashMap::new();
        for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
            let (f, p, n) = r?;
            out.entry((f, p)).or_default().push(n);
        }
        Ok(out)
    }

    pub fn symbols_of(&self, folder: &str, path: &str) -> Result<Vec<Sym>> {
        self.query(&format!("{SELECT} WHERE folder = ?1 AND path = ?2 ORDER BY start"), params![folder, path])
    }

    /// Symbols called `name` (or "Type.name"), exact case first.
    pub fn named(&self, name: &str) -> Result<Vec<Sym>> {
        let rows = self.query(&format!("{SELECT} WHERE name = ?1 OR qualified = ?1"), params![name])?;
        if !rows.is_empty() {
            return Ok(rows);
        }
        self.query(&format!("{SELECT} WHERE lower(name) = lower(?1) OR lower(qualified) = lower(?1)"), params![name])
    }

    /// A literal fragment, never a LIKE pattern. Used only by the
    /// explicitly requested substring search, not by code resolution.
    pub fn containing_name(&self, needle: &str) -> Result<Vec<Sym>> {
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        self.query(
            &format!(
                "{SELECT} WHERE instr(lower(qualified), lower(?1)) > 0
            ORDER BY lower(name) = lower(?1) DESC, length(name), qualified, folder, path, start LIMIT 3"
            ),
            params![needle],
        )
    }

    /// The innermost symbol around a line of a file.
    pub fn at(&self, folder: &str, path: &str, line: usize) -> Result<Option<Sym>> {
        Ok(self
            .query(
                &format!("{SELECT} WHERE folder = ?1 AND path = ?2 AND start <= ?3 AND end >= ?3 ORDER BY end - start LIMIT 1"),
                params![folder, path, line as i64],
            )?
            .pop())
    }

    /// Symbols that call `name`.
    /// Every name the code calls.
    pub fn called(&self) -> Result<std::collections::HashSet<String>> {
        let mut st = self.db.prepare("SELECT calls FROM symbols WHERE calls != ''")?;
        let mut out = std::collections::HashSet::new();
        for r in st.query_map([], |r| r.get::<_, String>(0))? {
            out.extend(r?.split_whitespace().map(str::to_string));
        }
        Ok(out)
    }

    pub fn callers(&self, name: &str) -> Result<Vec<Sym>> {
        // A literal underscore in a symbol is not a SQL LIKE wildcard.
        let literal = name.replace('!', "!!").replace('%', "!%").replace('_', "!_");
        let like = format!("% {literal} %");
        let rows = self.query(&format!("{SELECT} WHERE ' ' || calls || ' ' LIKE ?1 ESCAPE '!'"), params![like])?;
        Ok(rows)
    }

    /// Every symbol with what it calls, in the order `callers` gives them.
    pub(super) fn all_symbols(&self) -> Result<Vec<Sym>> {
        self.query(SELECT, [])
    }

    /// The call graph: every function and type (folder, path, qualified
    /// name), and an edge from each to what it calls, by name. A name many
    /// symbols share ("new", "len") says nothing of which one is meant: no
    /// edge.
    pub fn call_graph(&self) -> Result<CallGraph> {
        let mut st = self
            .db
            .prepare_cached("SELECT folder, path, qualified, name, calls FROM symbols WHERE kind != 'section'")?;
        let rows: Vec<(String, String, String, String, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            by_name.entry(r.3.as_str()).or_default().push(i);
        }
        let mut edges = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            for called in r.4.split(' ').filter(|c| !c.is_empty()) {
                let name = called.rsplit(['.', ':']).next().unwrap_or(called);
                match by_name.get(name) {
                    Some(targets) if targets.len() <= MANY_NAMED => {
                        edges.extend(targets.iter().filter(|&&t| t != i).map(|&t| (i, t)));
                    }
                    _ => {}
                }
            }
        }
        let nodes = rows.into_iter().map(|r| (r.0, r.1, r.2)).collect();
        Ok((nodes, edges))
    }

    /// Symbols closest in meaning to a text, with their similarity.
    pub fn nearest(&self, text: &str, n: usize) -> Result<Vec<(Sym, f32)>> {
        self.nearest_where(text, n, "kind != 'section'")
    }

    /// Sections of the project's Markdown files closest in meaning to a text.
    pub fn nearest_docs(&self, text: &str, n: usize) -> Result<Vec<(Sym, f32)>> {
        self.nearest_where(text, n, "kind = 'section'")
    }

    fn nearest_where(&self, text: &str, n: usize, filter: &str) -> Result<Vec<(Sym, f32)>> {
        let q = embed::ask(text);
        let mut st = self
            .db
            .prepare(&format!("SELECT s.rowid, v.vec FROM symbols s JOIN vectors v ON v.key = s.key WHERE {filter}"))?;
        let mut scored = Vec::new();
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let rusqlite::types::ValueRef::Blob(bytes) = row.get_ref(1)? else { continue };
            scored.push((row.get::<_, i64>(0)?, embed::similarity_le(&q, bytes)));
        }
        // On ties keep the original scan order; only the first n are read.
        embed::top_rows(&mut scored, n);
        let mut out = Vec::new();
        for (id, s) in scored.into_iter().take(n) {
            if let Some(sym) = self.query(&format!("{SELECT} WHERE rowid = ?1"), params![id])?.pop() {
                out.push((sym, s));
            }
        }
        Ok(out)
    }

    pub fn counts(&self) -> (i64, i64) {
        let n = |sql: &str| self.db.query_row(sql, [], |r| r.get(0)).unwrap_or(0);
        (n("SELECT COUNT(*) FROM files"), n("SELECT COUNT(*) FROM symbols"))
    }

    fn query(&self, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Sym>> {
        let mut st = self.db.prepare_cached(sql)?;
        let rows = st
            .query_map(p, |r| {
                Ok(Sym {
                    folder: r.get(0)?,
                    path: r.get(1)?,
                    name: r.get(2)?,
                    qualified: r.get(3)?,
                    kind: r.get(4)?,
                    start: r.get::<_, i64>(5)? as usize,
                    end: r.get::<_, i64>(6)? as usize,
                    signature: r.get(7)?,
                    doc: r.get(8)?,
                    calls: r.get::<_, String>(9)?.split(' ').filter(|s| !s.is_empty()).map(str::to_string).collect(),
                    body_hash: r.get::<_, i64>(10)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

/// A file to read again: its folder, its path, and its (mtime, size) now
/// (None: it is gone).
type Stale = (String, String, Option<(i64, u64)>);

/// The symbols (folder, path, qualified name) and the calls between them.
pub type CallGraph = (Vec<(String, String, String)>, Vec<(usize, usize)>);

/// Symbols sharing a name beyond this: a call to it is not followed.
const MANY_NAMED: usize = 4;

const SELECT: &str =
    "SELECT folder, path, name, qualified, kind, start, end, signature, doc, calls, body_hash FROM symbols";

/// Parses changed files on every core, each documented symbol with the text
/// its vector is of (its name's words, its comment, its file); one without a
/// comment is found by its name. Gone files have none.
fn parse_all(
    folders: &[Folder],
    changed: &[Stale],
    private: &ProjectBoundary,
) -> Vec<Vec<(parse::Symbol, Option<String>)>> {
    let dir_of = |key: &str| folders.iter().find(|f| f.key == key).map(|f| f.dir.clone());
    let one = |(folder, path, now): &Stale| -> Vec<(parse::Symbol, Option<String>)> {
        let (Some(_), Some(lang), Some(dir)) = (now, Lang::of(path), dir_of(folder)) else { return Vec::new() };
        let source = dir.join(path);
        if private.excludes_checkout(&source) {
            return Vec::new();
        }
        // (a source in another encoding still has its functions; a file
        // with zero bytes is no text)
        match crate::project::files::read_text(&source) {
            Ok(src) if !src.contains('\0') => {
                let file = path.replace(['/', '_', '.'], " ");
                parse::symbols(lang, &src)
                    .into_iter()
                    .map(|s| {
                        let said = !(s.doc.trim().is_empty() && s.about.trim().is_empty());
                        let said = said.then(|| {
                            let words = crate::search::words_of(&s.qualified).join(" ");
                            let about = if s.about.is_empty() { String::new() } else { format!("{}. ", s.about) };
                            // a function's comment says it in its first lines
                            let doc: String = s.doc.chars().take(SAID).collect();
                            format!("{words}. {doc}. {about}{file}")
                        });
                        (s, said)
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    };
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16);
    if changed.len() < 8 || threads == 1 {
        return changed.iter().map(one).collect();
    }
    let size = changed.len().div_ceil(threads);
    std::thread::scope(|s| {
        let handles: Vec<_> =
            changed.chunks(size).map(|part| s.spawn(move || part.iter().map(one).collect::<Vec<_>>())).collect();
        // each file keeps its place, also when a parser failed on a part
        let parts = handles.into_iter().zip(changed.chunks(size));
        parts.flat_map(|(h, part)| h.join().unwrap_or_else(|_| part.iter().map(|_| Vec::new()).collect())).collect()
    })
}

/// Symbols gone from one place whose body showed up under another name or
/// in another file.
fn renames(removed: &[(String, String, String, i64)], added: &[(String, String, String, i64)]) -> Vec<Rename> {
    // The index refreshes whole files. A namesake that was already
    // there, a symbol in another checkout, or a many-to-one match must
    // never silently retarget a user's note.
    use std::collections::HashSet;
    if removed.is_empty() || added.is_empty() {
        return Vec::new();
    }
    let old: HashSet<_> = removed.iter().map(|(f, p, q, _)| (f, p, q)).collect();
    let new: HashSet<_> = added.iter().map(|(f, p, q, _)| (f, p, q)).collect();
    let mut destinations = HashMap::new();
    for (f, p, q, h) in added {
        if !old.contains(&(f, p, q)) {
            destinations.entry((f, h)).and_modify(|v| *v = None).or_insert(Some((p, q)));
        }
    }
    let mut origins = HashMap::new();
    for (f, p, q, h) in removed {
        if !new.contains(&(f, p, q)) {
            *origins.entry((f, h)).or_insert(0usize) += 1;
        }
    }
    let mut out = Vec::new();
    for (f, p, q, h) in removed {
        if !new.contains(&(f, p, q))
            && origins.get(&(f, h)) == Some(&1)
            && let Some(&Some((p2, q2))) = destinations.get(&(f, h))
        {
            out.push(Rename { old_path: p.clone(), old: q.clone(), new_path: p2.clone(), new: q2.clone() });
        }
    }
    out
}

#[cfg(test)]
mod depth_tests {
    use super::*;

    #[test]
    fn note_follows_only_an_unambiguous_new_definition_in_the_same_checkout() {
        let symbol = |folder: &str, path: &str, name: &str| (folder.to_owned(), path.to_owned(), name.to_owned(), 42);
        let old = symbol("a", "gone.rs", "pay");
        let other = symbol("b", "other.rs", "refund");
        let existing = symbol("a", "here.rs", "refund");
        let new = symbol("a", "moved.rs", "pay");
        assert!(renames(std::slice::from_ref(&old), &[other]).is_empty());
        assert!(renames(&[old.clone(), existing.clone()], std::slice::from_ref(&existing)).is_empty());
        assert!(renames(&[old.clone(), existing.clone()], std::slice::from_ref(&new)).is_empty());
        let found = renames(&[old, existing.clone()], &[existing, new]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].new_path, "moved.rs");
    }
}

#[cfg(test)]
mod file_lookup {
    use super::*;

    #[test]
    fn owner_storage_is_not_a_source_in_a_checkout_with_nested_data_home() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let checkout = temp.path().join("checkout");
        let home = Home { root: checkout.join("data-home") };
        std::fs::create_dir_all(checkout.join("docs"))?;
        let project = home.create_project("harbor")?;
        Links::link(&home, &checkout, &project.name)?;
        // Ordinary documentation with this basename is still a project source.
        let public = "# Harbor interface\n\nNormal documentation about map layers.\n";
        std::fs::write(checkout.join("docs/preferences.md"), public)?;
        let orchard = home.create_project("orchard")?;
        std::fs::write(orchard.dir.join("records.md"), "# Orchard operations\n\nNormal orchard notes.\n")?;
        std::fs::write(home.root.join("preferences.md"), "# Owner-local fixture\n\nPlaceholder.\n")?;
        let old_path = project.meta_dir().join("code.db");
        let old = Connection::open(&old_path)?;
        old.execute_batch(SCHEMA)?;
        old.execute("INSERT INTO meta(key,value) VALUES ('schema',?1)", ["6/an-older-model"])?;
        let key = Links::load(&home).folders_of(&project.name).remove(0);
        old.execute("INSERT INTO files(folder,path,lang) VALUES (?1,'data-home/preferences.md','markdown')", [&key])?;
        old.execute(
            "INSERT INTO symbols(folder,path,name,kind) VALUES (?1,'data-home/preferences.md','placeholder','section')",
            [&key],
        )?;
        drop(old);
        let index = CodeIndex::open_as_is(&home, &project)?.expect("existing derived index");
        let files = index.files()?;
        assert!(files.iter().any(|(_, p, _)| p == "docs/preferences.md"));
        assert!(files.iter().all(|(_, p, _)| !p.starts_with("data-home/")));
        assert!(crate::index::Index::open(&orchard)?.note_by_path("records.md")?.is_some());
        assert!(index.symbols_of(&key, "data-home/preferences.md")?.is_empty());
        assert_eq!(std::fs::read_to_string(checkout.join("docs/preferences.md"))?, public);
        assert_eq!(
            std::fs::read_to_string(home.root.join("preferences.md"))?,
            "# Owner-local fixture\n\nPlaceholder.\n"
        );
        Ok(())
    }

    #[test]
    fn exact_and_suffix_matches_preserve_folder_precedence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = |name: &str| Folder { key: name.into(), dir: dir.path().join(name), name: name.into() };
        let idx = CodeIndex {
            db: Connection::open_in_memory()?,
            folders: vec![folder("a"), folder("b")],
            private: ProjectBoundary::new(dir.path()),
        };
        idx.db.execute_batch(SCHEMA)?;
        for (key, path) in [("a", "cart/mod.rs"), ("a", "data_ğ.rs"), ("b", "a/cart/mod.rs"), ("b", "shop/mod.rs")] {
            idx.db.execute("INSERT INTO files(folder,path,lang) VALUES (?1,?2,'rust')", params![key, path])?;
        }
        // Display name in the first folder before a literal in the next.
        let id = |k: &str, p: &str| Some((k.to_string(), p.to_string()));
        assert_eq!(idx.file("a/cart/mod.rs")?, id("a", "cart/mod.rs"));
        assert_eq!(idx.file("mod.rs")?, None);
        assert_eq!(idx.file("ğ.rs")?, id("a", "data_ğ.rs"));
        assert_eq!(idx.file(" ./shop\\mod.rs ")?, id("b", "shop/mod.rs"));
        let absolute = |p: &str| dir.path().join(p).to_string_lossy().into_owned();
        assert_eq!(idx.locate(&absolute("a/cart/mod.rs"))?, id("a", "cart/mod.rs"));
        assert_eq!(idx.locate(&absolute("a/shop/mod.rs"))?, None);
        assert_eq!(idx.locate(&absolute("b/shop/mod.rs"))?, id("b", "shop/mod.rs"));
        Ok(())
    }
}

#[cfg(test)]
mod literal_search {
    use super::*;
    #[test]
    fn underscore_and_percent_are_not_wildcards() -> Result<()> {
        let index = CodeIndex {
            db: Connection::open_in_memory()?,
            folders: vec![],
            private: ProjectBoundary::new(Path::new(".")),
        };
        index.db.execute_batch(SCHEMA)?;
        for s in ["pay_now", "payXnow", "pay%now", "pay!now"] {
            index.db.execute("INSERT INTO symbols(folder,path,name,qualified,kind,start,end,signature,doc,calls,body_hash) VALUES('', 'x', ?1, 'T.'||?1,'fn',1,1,'','',?1,0)", [s])?;
        }
        for q in ["pay_now", "pay%now", "pay!now"] {
            let rows = index.callers(q)?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].name, q);
            assert_eq!(index.containing_name(&q[3..])?.len(), 1);
        }
        assert!(index.containing_name("")?.is_empty());
        Ok(())
    }
}
