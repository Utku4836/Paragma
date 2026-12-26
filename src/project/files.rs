//! Writing notes safely when many `pg` processes run at once: one writer
//! per project at a time (the lock), and files replaced in one step (a
//! reader sees the old note or the new one, never half of it).

use anyhow::{Context, Result, bail};
use std::fs::{File, OpenOptions};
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
        crate::safe::create_dir(meta_dir)?;
        let path = meta_dir.join("lock");
        #[allow(clippy::disallowed_methods, reason = "a lock file, not memory")]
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

pub use crate::safe::{clear_leftovers, write as write_atomic, write_private as write_private_atomic, write_settings};

/// Reads a text file, tolerating the brief moment a rename holds it on
/// Windows.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Ok(b) => {
                return Ok(String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()));
            }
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

#[cfg(test)]
mod concurrent_io {
    use super::*;
    use crate::safe::temporary;

    #[test]
    fn simultaneous_replacements_are_whole_and_leave_no_temps() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("example.env");
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for byte in b'a'..=b'h' {
                let (p, gate) = (&path, &start);
                scope.spawn(move || {
                    gate.wait();
                    write_atomic(p, &vec![byte; 16384]).unwrap();
                    let data = std::fs::read(p).unwrap();
                    assert_eq!(data.len(), 16384);
                    assert!(data.iter().all(|x| x == &data[0]));
                });
            }
        });
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        assert_eq!(temporary(".example.env.12.tmp"), Some(12));
        assert_eq!(temporary(".example.env.3.42.tmp"), Some(42));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_settings_file_keeps_its_link_and_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let (real, link) = (d.path().join("kept.json"), d.path().join("settings.json"));
        std::fs::write(&real, "{}").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_settings(&link, b"{\"a\": 1}").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read(&real).unwrap(), b"{\"a\": 1}");
        assert_eq!(std::fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn invalid_sequences_are_still_lossy() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("example.md");
        write_atomic(&p, b"z\xffx").unwrap();
        assert_eq!(read_text(&p).unwrap(), "z\u{fffd}x");
    }
}
