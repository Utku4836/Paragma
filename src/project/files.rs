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
    write_atomic_with_access(path, data, false, false)
}

/// Replaces a settings file of another program: behind a link (settings
/// kept in a dotfiles folder) the file it points to, the link stays.
pub fn write_settings(path: &Path, data: &[u8]) -> Result<()> {
    let linked = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink());
    if !linked {
        return write_atomic(path, data);
    }
    let real = path.canonicalize().with_context(|| format!("follow the link {}", path.display()))?;
    write_atomic(&real, data)
}

/// Replaces a private text file without first creating a world-readable copy.
pub(crate) fn write_private_atomic(path: &Path, data: &[u8]) -> Result<()> {
    write_atomic_with_access(path, data, true, false)
}

/// Make the replacement durable before beginning a dependent file update.
pub(crate) fn write_private_durable(path: &Path, data: &[u8]) -> Result<()> {
    write_atomic_with_access(path, data, true, true)
}

fn write_atomic_with_access(path: &Path, data: &[u8], _private: bool, durable: bool) -> Result<()> {
    let dir = path.parent().context("file has no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("make the folder {}", dir.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("note");
    // Threads of one process can write the same file concurrently, and a
    // stale temp file can outlive its owner. Never truncate someone else's
    // temp. Keep the trailing PID so clear_leftovers still recognises it.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // a file only its owner may read stays so: the replacement is made with
    // the permissions of the file it replaces
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let was = std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.permissions().mode() & 0o777);
        // Restrict at creation, including copies arriving through sync.
        let private = _private || name.to_ascii_lowercase().ends_with(".env");
        let mode = if private { Some(0o600) } else { was };
        if let Some(m) = mode {
            options.mode(m);
        }
        mode
    };
    let (tmp, mut file) = loop {
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = dir.join(format!(".{name}.{seq}.{}.tmp", std::process::id()));
        match options.open(&p) {
            Ok(file) => break (p, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("write {}", path.display())),
        }
    };
    let written = file.write_all(data);
    #[cfg(unix)]
    let written = written.and_then(|_| match mode {
        // (the umask may have taken some away at creation)
        Some(m) => file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(m)),
        None => Ok(()),
    });
    let written = written.and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    // Windows refuses the rename while another process reads the old file
    // for an instant (antivirus, indexers, a parallel pg): try again briefly
    let mut tries = 0;
    loop {
        match replace(&tmp, path, durable) {
            Ok(()) => {
                #[cfg(unix)]
                if durable {
                    // The temporary file is already synced. Persist the
                    // directory entry before dependent writes can begin.
                    File::open(dir)?.sync_all().with_context(|| format!("sync {}", dir.display()))?;
                }
                return Ok(());
            }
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

fn replace(from: &Path, to: &Path, _durable: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    if _durable {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
        let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
        let (from, to) = (wide(from), wide(to));
        // Both NUL-terminated buffers stay live for the call. There is no
        // copy fallback: these files are neighbours on the same volume.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        return Ok(());
    }
    std::fs::rename(from, to)
}

/// The temporary file `write_atomic` writes before it replaces `path`:
/// `.<name>.<sequence>.<pid>.tmp` (older: `.<name>.<pid>.tmp`), beside it.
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
