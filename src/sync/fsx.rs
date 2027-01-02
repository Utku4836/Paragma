//! The file calls of sync, each error naming the file or folder it was
//! about (the system's own error says neither).

use anyhow::{Context, Result};
use std::path::Path;

pub fn read(p: impl AsRef<Path>) -> Result<Vec<u8>> {
    let p = p.as_ref();
    std::fs::read(p).with_context(|| format!("read {}", p.display()))
}

/// Absence is meaningful to sync (it can delete the other copy). A read
/// error is not absence: abort the pass rather than propagating it.
pub fn read_optional(p: impl AsRef<Path>) -> Result<Option<Vec<u8>>> {
    let p = p.as_ref();
    match std::fs::read(p) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", p.display())),
    }
}

pub fn write(p: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    let p = p.as_ref();
    let env = p.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().ends_with(".env"));
    if env || crate::safe::is_memory(p) {
        return crate::safe::write(p, bytes.as_ref());
    }
    crate::safe::write_plain(p, bytes).with_context(|| format!("write {}", p.display()))
}

/// Makes `to` a copy of `from` that shares its bytes on the disk where the
/// file system can (Btrfs, XFS, APFS); each stays its own file. Made at
/// `scratch` and checked against `bytes`, what was read of `from`, before
/// it takes its place. False: nothing changed, write the bytes instead.
#[allow(clippy::disallowed_methods, reason = "a copy into the sync's own clone, not memory")]
pub fn share(from: &Path, to: &Path, scratch: &Path, bytes: &[u8]) -> bool {
    let made = std::fs::copy(from, scratch).is_ok()
        && ordinary(scratch, to)
        && std::fs::read(scratch).is_ok_and(|b| b == bytes)
        && std::fs::rename(scratch, to).is_ok();
    if !made {
        let _ = std::fs::remove_file(scratch);
    }
    made
}

/// A copy takes its source's permissions along: the clone's file keeps its
/// own, a new one is an ordinary file (git would send the change).
#[cfg(unix)]
fn ordinary(copy: &Path, to: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(to).map_or(0o644, |m| m.permissions().mode() & 0o777);
    std::fs::set_permissions(copy, std::fs::Permissions::from_mode(mode)).is_ok()
}
#[cfg(not(unix))]
fn ordinary(_: &Path, _: &Path) -> bool {
    true
}

pub fn create_dir_all(p: impl AsRef<Path>) -> Result<()> {
    crate::safe::create_dir(p.as_ref())
}

pub fn remove_file(p: impl AsRef<Path>) -> Result<()> {
    crate::safe::remove(p.as_ref())
}

pub fn metadata(p: impl AsRef<Path>) -> Result<std::fs::Metadata> {
    let p = p.as_ref();
    std::fs::metadata(p).with_context(|| format!("look at {}", p.display()))
}

pub fn read_dir(p: impl AsRef<Path>) -> Result<std::fs::ReadDir> {
    let p = p.as_ref();
    std::fs::read_dir(p).with_context(|| format!("list the folder {}", p.display()))
}

/// Removes a file; one already gone (taken out meanwhile) is no error.
pub fn remove_gone(p: impl AsRef<Path>) -> Result<()> {
    match crate::safe::remove(p.as_ref()) {
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {
            Ok(())
        }
        done => done,
    }
}
