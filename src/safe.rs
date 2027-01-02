//! The one place that writes, removes and moves what is in memory;
//! clippy.toml keeps the rest of pg from doing it with std::fs.
//!
//! - A path given to pg is checked before it is used ([`Inside`],
//!   [`check_new`]): nothing in it leads out of its project.
//! - What is about to be overwritten, removed or moved is kept first, in
//!   `<home>/trash/` (safe/trash.rs). What cannot be kept is not changed.
//!
//! A path that is not memory (a sync's own files, another program's) is
//! written as it is, without either.

#![allow(clippy::disallowed_methods, reason = "the one place that changes files in memory")]

pub mod trash;

pub use trash::{By, change};

use crate::project::Project;
use anyhow::{Context, Result, bail};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// pg's own folders: no path a user or an agent gives goes into them.
const OWN: &[&str] = &[".pg", ".git", ".pg-files"];

/// Whether a name can be used at all: a folder or file pg and every system
/// takes. Names that are there are held to this much.
pub fn check_name(name: &str) -> Result<()> {
    let bad = |c: char| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control();
    if name.trim().is_empty() || name != name.trim() || name.starts_with('.') || name.chars().any(bad) {
        bail!("{name:?} cannot be a name: use letters, digits, spaces, '-' or '_'");
    }
    Ok(())
}

/// A name for something new: one Windows can have too.
pub fn check_new_name(name: &str) -> Result<()> {
    check_name(name)?;
    if name.ends_with('.') {
        bail!("{name:?} cannot be a name: Windows drops a dot at the end");
    }
    if device(name) {
        bail!("{name:?} cannot be a name: Windows keeps it for a device");
    }
    Ok(())
}

/// CON, NUL, COM1 ...: what Windows takes for a device, whatever follows a dot.
fn device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$") {
        return true;
    }
    stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")).is_some_and(|n| {
        let mut chars = n.chars();
        matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
    })
}

/// Refuses a new `name` in `dir` that differs from one there only in case:
/// on Windows and macOS the two are one file.
pub fn check_twin(dir: &Path, name: &str) -> Result<()> {
    let low = name.to_lowercase();
    let mut twin = None;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let found = e.file_name().to_string_lossy().into_owned();
        if found == name {
            return Ok(());
        }
        if found.to_lowercase() == low {
            twin = Some(found);
        }
    }
    match twin {
        Some(t) => {
            bail!("{t} is there already: a name that differs only in case is the same file on Windows and macOS")
        }
        None => Ok(()),
    }
}

/// Checks what is new in the path `rel` below `base` (a note's with its
/// .md): each part that is not there yet.
pub fn check_new(base: &Path, rel: &str) -> Result<()> {
    let mut dir = base.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        check_twin(&dir, part)?;
        let next = dir.join(part);
        if next.symlink_metadata().is_err() {
            check_new_name(part.strip_suffix(".md").unwrap_or(part))?;
        }
        dir = next;
    }
    Ok(())
}

/// One folder right below another, by its name alone: nothing that leads
/// elsewhere.
pub fn is_child_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(n)), None) if n == name)
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
}

/// A path inside a project's folder, checked: nothing in it leads out.
#[derive(Clone, Debug)]
pub struct Inside {
    /// In the project, with '/' and none at either end.
    pub rel: String,
    pub path: PathBuf,
}

impl Inside {
    /// `given` below the project's folder. Refused: ".", "..", a drive,
    /// pg's own folders, a name with a dot first that is not there, and a
    /// link on the way (the last part may be one: it is not followed).
    pub fn new(project: &Project, given: &str) -> Result<Inside> {
        let slashed = given.trim().replace('\\', "/");
        let parts: Vec<&str> = slashed.split('/').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            bail!("no path given");
        }
        let mut path = project.dir.clone();
        if is_link(&path) {
            bail!("{} is a link: pg changes nothing through a link", project.name);
        }
        for (i, part) in parts.iter().enumerate() {
            // (Windows drops trailing dots and spaces: ".. " is ".." there)
            if part.trim_end_matches([' ', '.']).is_empty() {
                bail!("{given:?} is not a path in memory: \".\" and \"..\" are refused");
            }
            let drive = matches!(part.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic());
            if drive || Path::new(part).components().any(|c| !matches!(c, Component::Normal(_))) {
                bail!("{given:?} is not a path in memory: give it from the project's folder, without a drive");
            }
            path.push(part);
            if part.starts_with('.')
                && (OWN.iter().any(|own| own.eq_ignore_ascii_case(part)) || path.symlink_metadata().is_err())
            {
                bail!("{given:?} is not a path in memory: {part} is pg's own, or a name no note can have");
            }
            if i + 1 < parts.len() && is_link(&path) {
                bail!("{} is a link: pg changes nothing through a link", parts[..=i].join("/"));
            }
        }
        Ok(Inside { rel: parts.join("/"), path })
    }
}

pub(crate) fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink())
}

/// Memories besides the one $PARAGMA_HOME names (unit tests).
#[cfg(test)]
static OTHERS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Counts `root` as a memory too.
#[cfg(all(test, paragma_local))]
pub fn known(root: &Path) {
    OTHERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(root.to_path_buf());
}

/// A file or folder of memory: its memory's folder and its path in it.
pub(crate) struct Place {
    pub root: PathBuf,
    /// "projects/shop/notes/x.md"
    pub rel: String,
}

/// The place `path` has in memory; None: it is not memory.
pub(crate) fn place_of(path: &Path) -> Result<Option<Place>> {
    let mut roots = vec![crate::project::Home::locate().root];
    if let Ok(real) = roots[0].canonicalize()
        && real != roots[0]
    {
        roots.push(real);
    }
    #[cfg(test)]
    roots.extend(OTHERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().cloned());
    for root in roots {
        let Ok(rest) = path.strip_prefix(&root) else { continue };
        let parts: Vec<_> = rest.components().map(|c| c.as_os_str().to_string_lossy()).collect();
        let parts: Vec<&str> = parts.iter().map(AsRef::as_ref).collect();
        if !is_content(&parts) {
            return Ok(None);
        }
        if rest.to_str().is_none() {
            bail!("{} is not a UTF-8 name: pg cannot keep it, nothing was changed", path.display());
        }
        return Ok(Some(Place { root, rel: parts.join("/") }));
    }
    Ok(None)
}

/// Whether a path in a memory's folder is what memory holds, and not an
/// index, a lock, a temporary file or the folder links (kept by their changes).
fn is_content(parts: &[&str]) -> bool {
    let last = parts.last().copied().unwrap_or_default();
    if parts.contains(&"..") {
        return matches!(parts.first(), Some(&"projects" | &"user"));
    }
    match parts {
        ["projects", first, ..] => {
            !first.starts_with(".links")
                && !parts.iter().any(|p| matches!(*p, ".pg" | ".git"))
                && !last.ends_with(".tmp")
        }
        ["user", _, ..] => last != "lock" && !last.ends_with(".tmp"),
        [".personal", ..] | ["preferences.md"] => true,
        _ => false,
    }
}

/// The place of `path`, after refusing a change that would go through a link
/// or "..". `last_too`: the path itself must not be a link.
fn guard(path: &Path, last_too: bool) -> Result<Option<Place>> {
    let Some(at) = place_of(path)? else { return Ok(None) };
    if path.components().any(|c| c == Component::ParentDir) {
        bail!("{} leads out of memory: nothing was changed", path.display());
    }
    let parts: Vec<&str> = at.rel.split('/').collect();
    let mut p = at.root.clone();
    for (i, part) in parts.iter().enumerate() {
        p.push(part);
        // (projects/ and user/ may themselves be links)
        if i >= 1 && (i + 1 < parts.len() || last_too) && is_link(&p) {
            bail!("{} is a link: pg changes nothing through a link", parts[..=i].join("/"));
        }
    }
    Ok(Some(at))
}

/// The folders on the way to `path` that are not there, outermost first.
fn missing(path: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> =
        path.ancestors().take_while(|p| !p.as_os_str().is_empty() && !p.exists()).map(Path::to_path_buf).collect();
    out.reverse();
    out
}

/// Replaces `path` with `data` in one step, creating missing folders.
pub fn write(path: &Path, data: &[u8]) -> Result<()> {
    put(path, data, false)
}

/// As [`write`], for a file only its owner may read.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    put(path, data, true)
}

/// Replaces a settings file of another program: behind a link (settings
/// kept in a dotfiles folder) the file it points to, the link stays.
pub fn write_settings(path: &Path, data: &[u8]) -> Result<()> {
    if !is_link(path) {
        return write(path, data);
    }
    let real = path.canonicalize().with_context(|| format!("follow the link {}", path.display()))?;
    write(&real, data)
}

fn put(path: &Path, data: &[u8], private: bool) -> Result<()> {
    if let Some(at) = guard(path, true)? {
        let folders = path.parent().map(missing).unwrap_or_default();
        trash::before_write(&at, path, data, &folders)
            .with_context(|| format!("keep what {} holds now; nothing was changed", at.rel))?;
    }
    atomic(path, data, private)
}

fn atomic(path: &Path, data: &[u8], _private: bool) -> Result<()> {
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
    let renamed = retry(|| std::fs::rename(&tmp, path));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    renamed.with_context(|| format!("write {}", path.display()))
}

/// Windows refuses a rename while another process reads the file for an
/// instant (antivirus, indexers, a parallel pg): tried again briefly.
fn retry(mut f: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match f() {
            Err(e) if tries < 50 && e.kind() != std::io::ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            done => return done,
        }
    }
}

/// Makes the folder and those on the way to it.
pub fn create_dir(path: &Path) -> Result<()> {
    if guard(path, false)?.is_some() {
        trash::made(&missing(path))?;
    }
    std::fs::create_dir_all(path).with_context(|| format!("make the folder {}", path.display()))
}

/// A folder only its owner may look into.
pub fn create_private_dir(path: &Path) -> std::io::Result<()> {
    if matches!(guard(path, false), Ok(Some(_))) {
        trash::made(&missing(path)).map_err(|e| {
            let kind = e.chain().find_map(|c| c.downcast_ref::<std::io::Error>().map(std::io::Error::kind));
            std::io::Error::new(kind.unwrap_or(std::io::ErrorKind::Other), e)
        })?;
    }
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        let mut builder = builder;
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    builder.create(path)
}

/// Whether `path` is something memory holds.
pub fn is_memory(path: &Path) -> bool {
    matches!(place_of(path), Ok(Some(_)) | Err(_))
}

/// Writes a file that is not memory, as it is: a state file or a log of pg's
/// own, a probe of a sync's place.
pub fn write_plain(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> std::io::Result<()> {
    not_memory(path.as_ref())?;
    std::fs::write(path, data)
}

/// A file to take a lock on: made when missing, never emptied.
pub fn lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    not_memory(path)?;
    OpenOptions::new().create(true).truncate(false).write(true).open(path)
}

/// A log to add lines to.
pub fn log_file(path: &Path) -> std::io::Result<std::fs::File> {
    not_memory(path)?;
    OpenOptions::new().create(true).append(true).open(path)
}

/// Locks and logs are beside memory, never in it: nothing keeps what they
/// held.
fn not_memory(path: &Path) -> std::io::Result<()> {
    if is_memory(path) {
        return Err(std::io::Error::other(format!("{} is memory", path.display())));
    }
    Ok(())
}

/// Takes a file out: into the trash when it is memory.
pub fn remove(path: &Path) -> Result<()> {
    match guard(path, false)? {
        Some(at) => trash::take(&at, path),
        None => std::fs::remove_file(path).map_err(Into::into),
    }
    .with_context(|| format!("remove {}", path.display()))
}

/// Takes a folder, or a file, out with all in it: into the trash when it is
/// memory. Its key files stay in memory, in projects/.archive/.
pub fn remove_tree(path: &Path) -> Result<()> {
    match guard(path, false)? {
        Some(at) => trash::take_tree(&at, path),
        None => std::fs::remove_dir_all(path).map_err(Into::into),
    }
    .with_context(|| format!("remove {}", path.display()))
}

/// Takes out an empty folder; whether it did.
pub fn remove_empty_dir(path: &Path) -> bool {
    let Ok(at) = guard(path, false) else { return false };
    let gone = std::fs::remove_dir(path).is_ok();
    if gone && at.is_some() {
        trash::unmade(path);
    }
    gone
}

/// Moves a file or folder. In memory the move is noted, and a file in the
/// way is kept first.
pub fn rename(from: &Path, to: &Path) -> Result<()> {
    let (a, b) = (guard(from, false)?, guard(to, false)?);
    if b.is_some() && to.symlink_metadata().is_ok_and(|m| !m.is_dir()) && !same_file(from, to) {
        remove(to)?;
    }
    let moved = match (&a, &b) {
        (None, None) => None,
        _ => Some(trash::before_move(a.as_ref().or(b.as_ref()).context("a path in memory")?, from)?),
    };
    retry(|| std::fs::rename(from, to)).with_context(|| format!("move {} to {}", from.display(), to.display()))?;
    if let Some(files) = moved {
        trash::moved(a.as_ref(), b.as_ref(), files)?;
    }
    Ok(())
}

/// The two names one file has on a system that does not tell case apart.
fn same_file(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        && matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Puts a new file written aside in place, never over one there.
pub fn persist(tmp: tempfile::NamedTempFile, to: &Path) -> Result<()> {
    if to.symlink_metadata().is_err() {
        creating(to, &std::fs::read(tmp.path())?)?;
    }
    tmp.persist_noclobber(to).map_err(|e| e.error)?;
    Ok(())
}

/// Makes a new file, never over one there.
pub fn create_new(path: &Path, data: &[u8]) -> Result<()> {
    if path.symlink_metadata().is_err() {
        creating(path, data)?;
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

/// A second name for a file, where the system can; a new one, never over one
/// there.
pub fn hard_link(from: &Path, to: &Path) -> Result<()> {
    if to.symlink_metadata().is_err() {
        creating(to, &std::fs::read(from)?)?;
    }
    std::fs::hard_link(from, to)?;
    Ok(())
}

fn creating(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(at) = guard(path, true)? {
        trash::before_write(&at, path, data, &[])?;
    }
    Ok(())
}

/// The temporary file a write makes before it replaces `path`:
/// `.<name>.<sequence>.<pid>.tmp` (older: `.<name>.<pid>.tmp`), beside it.
pub(crate) fn temporary(name: &str) -> Option<u32> {
    let rest = name.strip_prefix('.')?.strip_suffix(".tmp")?;
    rest.rsplit_once('.')?.1.parse().ok()
}

/// Leftovers of a write whose process was killed before it ended: its
/// temporary file, still in the folder. Removed once that process is gone
/// (or after an hour, its number perhaps taken by another); how many.
pub fn clear_leftovers(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let found: Vec<(PathBuf, u32)> =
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

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../unit/src/safe.rs"]
mod tests;
