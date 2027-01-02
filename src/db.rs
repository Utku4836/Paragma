//! Opening the project's SQLite files (`.pg/*.db`), the same way for all.

use anyhow::{Context, Result};
use rusqlite::{Connection, ErrorCode};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long a call waits for another process holding the file.
const WAIT: Duration = Duration::from_secs(60);

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        crate::safe::create_dir(dir)?;
    }
    let db = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
    db.busy_timeout(WAIT)?;
    write_ahead_log(&db)?;
    db.execute_batch("PRAGMA synchronous = NORMAL;")?;
    Ok(db)
}

/// Readers and a writer at the same time. The mode is kept in the file, but
/// turning it on for a new file needs the file alone, and SQLite answers
/// "locked" at once instead of waiting when other processes have it open
/// (many conversations opening a new project together), so this waits.
fn write_ahead_log(db: &Connection) -> Result<()> {
    let start = Instant::now();
    loop {
        match db.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0)) {
            Ok(_) => return Ok(()),
            Err(e) if busy(&e) && start.elapsed() < WAIT => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.into()),
        }
    }
}

pub fn busy(e: &rusqlite::Error) -> bool {
    matches!(e.sqlite_error_code(), Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked))
}

/// Whether an error says a database file is damaged (not a database, or
/// broken inside), as opposed to busy or missing.
pub fn broken(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<rusqlite::Error>().is_some_and(|e| {
            matches!(e.sqlite_error_code(), Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt))
        })
    })
}

/// Whether an error says pg was not let in: a file or folder it may not
/// read or write (a sandbox around the agent, a folder of another user, a
/// file kept read-only), as opposed to damaged or busy.
pub fn denied(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
            || c.downcast_ref::<rusqlite::Error>().is_some_and(|e| {
                matches!(
                    e.sqlite_error_code(),
                    Some(ErrorCode::CannotOpen | ErrorCode::PermissionDenied | ErrorCode::ReadOnly)
                )
            })
    })
}

/// The command only looks at memory: where pg may not write (the sandbox of
/// an agent), it works on copies in this process and forgets them.
static LOOKS: AtomicBool = AtomicBool::new(false);
static COPIED: AtomicBool = AtomicBool::new(false);

pub fn only_looks() {
    LOOKS.store(true, Ordering::Relaxed);
}

/// Whether this command works on copies: nothing it would note is kept.
pub fn copied() -> bool {
    COPIED.load(Ordering::Relaxed)
}

/// The file's content in memory; empty when there is no file.
fn copy(path: &Path) -> Result<Connection> {
    use rusqlite::OpenFlags;
    let mut own = Connection::open_in_memory()?;
    if path.is_file() {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI;
        let whole = |db: &Connection| db.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(())).is_ok();
        // with what its log holds when SQLite may look at it, else the file alone
        let file = match Connection::open_with_flags(path, flags).ok().filter(whole) {
            Some(db) => db,
            None => {
                let name: String = path
                    .to_string_lossy()
                    .replace('\\', "/")
                    .chars()
                    .map(|c| if matches!(c, '?' | '#' | '%') { format!("%{:02x}", c as u32) } else { c.to_string() })
                    .collect();
                Connection::open_with_flags(format!("file:{name}?immutable=1"), flags)?
            }
        };
        rusqlite::backup::Backup::new(&file, &mut own)?.run_to_completion(1000, Duration::ZERO, None)?;
    }
    COPIED.store(true, Ordering::Relaxed);
    Ok(own)
}

/// Opens one of pg's own databases that can be made again (the indexes,
/// from the notes and the code) or started anew (`state.db`), and gets it
/// ready with `prepare` (its tables, brought up to date). When the file
/// turns out damaged (a crash of the computer, a disk, a sync tool), it is
/// moved aside as `<name>.broken-<time>` for a look and a new one is made,
/// instead of every command failing on it.
pub fn open_or_renew<T>(path: &Path, mut prepare: impl FnMut(Connection) -> Result<T>) -> Result<T> {
    match open(path).and_then(&mut prepare) {
        Err(e) if LOOKS.load(Ordering::Relaxed) && denied(&e) && !may_write(path) => copy(path).and_then(prepare),
        Err(e) if broken(&e) => {
            // the new file is made and made ready while the lock is held:
            // another pg that met the damaged one looks at it only when it
            // is whole (half made, it looked damaged and was moved aside
            // under the pg making it: "attempt to write a readonly database")
            let _lock = aside(path)?;
            open(path).and_then(prepare)
        }
        // another pg is moving a damaged file aside and making a new one: the
        // file cannot be opened, or was moved under this one, for a moment
        Err(e) if moving(&e) => {
            wait_aside(path)?;
            open(path).and_then(prepare)
        }
        other => other,
    }
}

/// Whether a file can be made next to this one.
fn may_write(path: &Path) -> bool {
    let probe = path.with_extension(format!("probe-{}", std::process::id()));
    let made = crate::safe::lock_file(&probe).is_ok();
    if made {
        let _ = crate::safe::remove(&probe);
    }
    made
}

/// Errors met while another pg moves the file aside and makes it anew.
fn moving(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<rusqlite::Error>()
            .is_some_and(|e| matches!(e.sqlite_error_code(), Some(ErrorCode::CannotOpen | ErrorCode::ReadOnly)))
    })
}

/// Waits while another pg holds the lock of moving `path` aside.
fn wait_aside(path: &Path) -> Result<()> {
    let start = Instant::now();
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".aside-lock");
    let Ok(lock) = crate::safe::lock_file(lock_path.as_ref()) else {
        return Ok(());
    };
    while lock.try_lock().is_err() && start.elapsed() < WAIT {
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Moves a damaged database and its journal aside. Another pg may have
/// done it already and made a new one meanwhile: the file is moved only
/// while it is still damaged.
pub fn set_aside(path: &Path) -> Result<()> {
    aside(path).map(drop)
}

/// `set_aside`, the lock kept: held while the new file is made.
fn aside(path: &Path) -> Result<std::fs::File> {
    let start = Instant::now();
    let stamp = crate::output::now();
    // one pg at a time looks and moves: two that both found it damaged
    // must not have the second move the new file the first one's made
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".aside-lock");
    let lock = crate::safe::lock_file(lock_path.as_ref())?;
    while lock.try_lock().is_err() {
        if start.elapsed() > WAIT {
            anyhow::bail!("{} is damaged and another pg is setting it aside", path.display());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    loop {
        if !path.exists() || !still_broken(path) {
            return Ok(lock);
        }
        let aside = |suffix: &str| {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(format!("{suffix}.broken-{stamp}"));
            path.with_file_name(name)
        };
        // the journal belongs to the damaged file: it goes with it
        let mut moved = crate::safe::rename(path, &aside("")).is_ok();
        for side in ["-wal", "-shm"] {
            let mut p = path.as_os_str().to_os_string();
            p.push(side);
            let p = std::path::PathBuf::from(p);
            if p.exists() {
                moved &= crate::safe::rename(&p, &aside(side)).is_ok() || !p.exists();
            }
        }
        if moved {
            return Ok(lock);
        }
        // Windows refuses while another pg still has it open: it lets go
        // as soon as it meets the same damage
        if start.elapsed() > WAIT {
            anyhow::bail!("{} is damaged and another program keeps it open", path.display());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Whether pg's database at `path` is damaged (a missing one is not).
pub fn damaged(path: &Path) -> bool {
    path.is_file() && still_broken(path)
}

/// Whether the file at `path` is damaged now (opened afresh): a busy file
/// is not.
fn still_broken(path: &Path) -> bool {
    let check = || -> Result<String> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(WAIT)?;
        Ok(db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?)
    };
    match check() {
        Ok(answer) => answer != "ok",
        Err(e) => broken(&e),
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../unit/src/db.rs"]
mod tests;
