//! Writing notes safely when many `pg` processes run at once: one writer
//! per project at a time (the lock), and files replaced in one step (a
//! reader sees the old note or the new one, never half of it).

use anyhow::{Context, Result, bail};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a writer waits for another one before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// The project's write lock, held until dropped.
pub struct WriteLock {
    _file: File,
}

impl WriteLock {
    pub fn take(meta_dir: &Path) -> Result<WriteLock> {
        std::fs::create_dir_all(meta_dir).with_context(|| format!("make the folder {}", meta_dir.display()))?;
        let path = meta_dir.join("lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => {
                    // a pg older than the project's data writes nothing into it
                    crate::state::migrate::check(&meta_dir.join("state.db"))?;
                    return Ok(WriteLock { _file: file });
                }
                Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => {
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    bail!("another pg kept the project busy for {}s", LOCK_WAIT.as_secs())
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e).context("lock the project"),
            }
        }
    }
}

/// Identity and exact on-disk bytes of a note before an autonomous move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NoteStamp {
    pub id: String,
    pub digest: String,
}

impl NoteStamp {
    /// Use the actual rendered buffer, not a later read of the file.
    pub fn rendered(id: &str, bytes: &[u8]) -> Self {
        Self { id: id.into(), digest: digest(bytes) }
    }

    pub fn read(path: &Path) -> Result<(crate::note::Note, Self)> {
        // Do not normalize invalid UTF-8 or follow a non-note replacement.
        if !std::fs::symlink_metadata(path)?.file_type().is_file() {
            bail!("{} is not a regular note", path.display());
        }
        let bytes = std::fs::read(path)?;
        let note = crate::note::Note::parse(std::str::from_utf8(&bytes)?);
        let id = note.id().filter(|v| !v.is_empty()).context("note has no id")?;
        let stamp = Self::rendered(id, &bytes);
        Ok((note, stamp))
    }

    /// Caller must hold the same write lock as the subsequent edit/rename.
    pub fn verify(&self, path: &Path) -> Result<crate::note::Note> {
        let (note, found) = Self::read(path)?;
        if &found != self {
            bail!("{} changed; inspect it before undoing or moving it", path.display());
        }
        Ok(note)
    }
}

/// Bytes observed for a target (including verified absence). Used by
/// reviewed note edits; the caller verifies it under the mutation lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileEvidence {
    pub rel: String,
    pub digest: Option<String>,
}

impl FileEvidence {
    pub fn read(project: &super::Project, rel: &str) -> Result<Self> {
        let data = regular_note_bytes(&project.note_file(rel))?;
        Ok(Self { rel: rel.into(), digest: data.as_ref().map(|bytes| digest(bytes)) })
    }

    pub fn verify(&self, project: &super::Project, rel: &str) -> Result<()> {
        if self.rel != rel || Self::read(project, rel)? != *self {
            bail!("{rel} changed since review");
        }
        Ok(())
    }
}

pub(crate) fn regular_note_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(std::fs::read(path)?)),
        Ok(_) => bail!("{} is not a regular note", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

/// Replaces `path` with `data` in one step, creating missing folders.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("file has no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("make the folder {}", dir.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("note");
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    // Windows refuses the rename while another process reads the old file
    // for an instant (antivirus, indexers, a parallel pg): try again briefly
    let mut tries = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e).with_context(|| format!("write {}", path.display()));
            }
        }
    }
}

/// The temporary file `write_atomic` writes before it replaces `path`:
/// `.<name>.<pid>.tmp`, beside it.
fn temporary(name: &str) -> Option<u32> {
    let rest = name.strip_prefix('.')?.strip_suffix(".tmp")?;
    rest.rsplit_once('.')?.1.parse().ok()
}

/// Leftovers of a write whose process was killed before it ended: its
/// temporary file, still in the folder. Removed once that process is gone
/// (or after an hour, its number perhaps taken by another); how many.
pub fn clear_leftovers(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let found: Vec<(std::path::PathBuf, u32)> =
        entries.flatten().filter_map(|e| Some((e.path(), temporary(&e.file_name().to_string_lossy())?))).collect();
    if found.is_empty() {
        return 0;
    }
    let running = crate::state::conversation::Running::now();
    let hour = Duration::from_secs(3600);
    let mut cleared = 0;
    for (path, pid) in found {
        let old = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > hour);
        let dead = pid != std::process::id() && !running.has(pid);
        if (dead || old) && std::fs::remove_file(&path).is_ok() {
            cleared += 1;
        }
    }
    cleared
}

/// Reads a text file, tolerating the brief moment a rename holds it on
/// Windows.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Ok(b) => return Ok(String::from_utf8_lossy(&b).into_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/project/files.rs"]
mod tests;
