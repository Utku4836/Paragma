//! Stored vectors, each under a key made of its text: a note renamed, moved
//! or indexed again keeps the ones whose text is the same. A text without
//! one waits in the same database until a short background pg (`pg vectors`)
//! computes it; until then it is found by its words.
//!
//! `PARAGMA_VECTORS=now` computes them at once, in the same process (tests);
//! `notes` does so for notes and leaves code waiting (measurements); `off`
//! leaves all of them waiting.

use crate::project::{Home, Project};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::path::Path;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS vectors(key INTEGER PRIMARY KEY, vec BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS waiting(n INTEGER PRIMARY KEY, key INTEGER NOT NULL UNIQUE, text TEXT NOT NULL);
";

/// Texts computed between two writes.
const BATCH: usize = 24;
/// Vectors nothing uses any more that may stay: a text often comes back.
const UNUSED: i64 = 2000;

fn key(text: &str) -> i64 {
    let mut h = Sha256::new();
    h.update(super::fingerprint());
    h.update([0]);
    h.update(text);
    let d = h.finalize();
    i64::from_le_bytes(d[..8].try_into().expect("8 bytes"))
}

/// The key a text's vector has or will have; it waits when there is none.
pub fn want(db: &Connection, text: &str) -> Result<i64> {
    let key = key(text);
    db.prepare_cached(
        "INSERT OR IGNORE INTO waiting(key, text) SELECT ?1, ?2 WHERE NOT EXISTS (SELECT 1 FROM vectors WHERE key = ?1)",
    )?
    .execute(params![key, text])?;
    Ok(key)
}

/// How many texts have no vector yet.
pub fn waiting(db: &Connection) -> i64 {
    db.query_row("SELECT COUNT(*) FROM waiting", [], |r| r.get(0)).unwrap_or(0)
}

fn any_waiting(db: &Connection) -> bool {
    db.query_row("SELECT EXISTS (SELECT 1 FROM waiting)", [], |r| r.get(0)).unwrap_or(false)
}

/// Computes what waits, a batch at a time, the newest first (what was just
/// written is asked for soonest): nothing is locked meanwhile, and
/// a run cut short loses one batch at most. How many. It stops when a whole
/// batch stays on the list all the same (a damaged index, or another pg that
/// took it out first): the same texts again would never end.
fn work(db: &Connection, threads: usize) -> Result<usize> {
    let mut done = 0;
    loop {
        // its project was removed or archived meanwhile: nobody will ask
        if db.path().is_some_and(|p| !p.is_empty() && !Path::new(p).exists()) {
            return Ok(done);
        }
        let batch: Vec<(i64, String)> = db
            .prepare_cached("SELECT key, text FROM waiting ORDER BY n DESC LIMIT ?1")?
            .query_map([BATCH as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if batch.is_empty() {
            return Ok(done);
        }
        let texts: Vec<&str> = batch.iter().map(|b| b.1.as_str()).collect();
        let vectors = super::read(&texts, threads);
        let tx = db.unchecked_transaction()?;
        let mut left = 0;
        for ((key, _), v) in batch.iter().zip(vectors) {
            left += keep(&tx, *key, &v)?;
        }
        tx.commit()?;
        done += left;
        if left == 0 {
            return Ok(done);
        }
    }
}

/// Stores a text's vector and takes the text off the list: how many left it.
fn keep(db: &Connection, key: i64, v: &[f32]) -> Result<usize> {
    db.prepare_cached("INSERT OR REPLACE INTO vectors(key, vec) VALUES (?1, ?2)")?
        .execute(params![key, super::to_bytes(v)])?;
    Ok(db.prepare_cached("DELETE FROM waiting WHERE key = ?1")?.execute([key])?)
}

/// The vectors of these texts, computing the ones not stored (for work
/// already in the background).
pub fn vectors(db: &Connection, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    let mut out: Vec<Option<Vec<f32>>> = Vec::with_capacity(texts.len());
    let mut st = db.prepare_cached("SELECT vec FROM vectors WHERE key = ?1")?;
    for t in texts {
        let v: Option<Vec<u8>> = st.query_row([key(t)], |r| r.get(0)).optional()?;
        out.push(v.map(|b| super::from_bytes(&b)));
    }
    let missing: Vec<usize> = (0..texts.len()).filter(|i| out[*i].is_none()).collect();
    for some in missing.chunks(BATCH) {
        let read: Vec<&str> = some.iter().map(|i| texts[*i].as_str()).collect();
        for (i, v) in some.iter().zip(super::read(&read, background_threads())) {
            keep(db, key(&texts[*i]), &v)?;
            out[*i] = Some(v);
        }
    }
    Ok(out.into_iter().flatten().collect())
}

/// Takes out what no row of `table` names in `columns`, once there is much of it.
fn clear(db: &Connection, table: &str, columns: &[&str]) -> Result<()> {
    let used: Vec<String> = columns.iter().map(|c| format!("SELECT {c} FROM {table} WHERE {c} IS NOT NULL")).collect();
    let unused = format!("key NOT IN ({})", used.join(" UNION "));
    let n: i64 = db.query_row(&format!("SELECT COUNT(*) FROM vectors WHERE {unused}"), [], |r| r.get(0))?;
    if n > UNUSED {
        db.execute(&format!("DELETE FROM vectors WHERE {unused}"), [])?;
    }
    Ok(())
}

/// Half the cores: the user's own work goes first.
fn background_threads() -> usize {
    (super::cores() / 2).max(1)
}

/// After an index was brought up to date: what waits is computed at once or
/// in the background, as the environment says.
pub fn after_sync(project: &Project, db: &Connection, code: bool) -> Result<()> {
    match std::env::var("PARAGMA_VECTORS").as_deref() {
        Ok("off") => {}
        Ok("notes") if code => {}
        Ok("now" | "notes") => {
            // several started together: the first does the work of all
            let _turn = root_of(project).and_then(|root| {
                let f = lock_file(root).ok()?;
                f.lock().ok()?;
                Some(f)
            });
            work(db, super::cores())?;
        }
        _ if any_waiting(db) => start(project),
        _ => {}
    }
    Ok(())
}

/// The folder that holds pg's memory, from a project's.
fn root_of(project: &Project) -> Option<&Path> {
    project.dir.parent()?.parent()
}

/// Starts the background run, unless one works already.
fn start(project: &Project) {
    let Some(root) = root_of(project) else { return };
    if !matches!(lock(root), Ok(Some(_))) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let mut c = std::process::Command::new(exe);
    c.args(["-p", &project.name, "vectors"])
        .current_dir(root)
        .env("PARAGMA_HOME", root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _ = crate::sync::detach(&mut c);
}

fn lock_file(root: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(root.join(".vectors.lock"))
}

/// One run on a computer at a time.
fn lock(root: &Path) -> Result<Option<std::fs::File>> {
    let f = lock_file(root)?;
    Ok(f.try_lock().is_ok().then_some(f))
}

/// The background run: this project first, then whatever waits in the
/// others; notes before code. It ends when nothing waits.
pub fn run(home: &Home, first: Option<&Project>) -> Result<()> {
    let Some(_lock) = lock(&home.root)? else { return Ok(()) };
    step_back();
    let mut projects: Vec<Project> = first.cloned().into_iter().collect();
    projects.extend(home.projects().into_iter().filter(|p| first.is_none_or(|f| f.name != p.name)));
    loop {
        let mut done = 0;
        for (file, table, columns) in
            [("index.db", "chunks", &["key", "said"][..]), ("code.db", "symbols", &["key"][..])]
        {
            for p in &projects {
                let path = p.meta_dir().join(file);
                if !path.is_file() {
                    continue;
                }
                // another pg may be building it, or it is an older one's
                let Ok(db) = crate::db::open(&path) else { continue };
                if any_waiting(&db) {
                    done += work(&db, background_threads()).unwrap_or(0);
                    let _ = clear(&db, table, columns);
                }
            }
        }
        if done == 0 {
            return Ok(());
        }
    }
}

/// Below the user's own programs.
fn step_back() {
    #[cfg(unix)]
    // SAFETY: changes only this process's priority
    unsafe {
        libc::nice(10);
    }
    #[cfg(windows)]
    // SAFETY: changes only this process's priority
    unsafe {
        use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass};
        SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
}
