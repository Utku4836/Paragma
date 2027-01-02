//! What a change overwrote, removed or moved, kept in `<home>/trash/`, one
//! folder a change (`<time>-<number>/`): change.json (what it was),
//! items.jsonl (each step, written as it is done) and f/ (what was there).
//! Only on this computer: never synced, searched or listed with memory.
//! Key files are never kept here, and a kept key's value in another file is
//! left out of its copy.
//!
//! A change is what one command did (or what pg did by itself, or a sync);
//! `pg undo` lists and takes them back, and taking one back is a change too.

use super::{Place, atomic, guard, is_link};
use crate::output::now;
use crate::project::{Home, Project, files::digest};
use crate::settings::Settings;
use crate::state::links::Links;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Who made a change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum By {
    /// A command or the screen, asked for.
    #[default]
    User,
    /// What pg wrote by itself (a handoff, a draft record).
    Auto,
    /// What came from other computers.
    Sync,
    /// pg's own upkeep, as part of a command that only looks.
    Pg,
}

/// change.json.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Header {
    pub n: u64,
    pub at: i64,
    pub by: By,
    pub command: String,
    pub summary: String,
    /// The project the command ran in.
    pub from: Option<String>,
    /// The projects it changed; none: personal memory only.
    pub projects: Vec<String>,
    /// The projects it took out.
    pub removed: Vec<String>,
    /// The change it took back (0: pg's own action from before changes
    /// were kept).
    pub undoes: Option<u64>,
    /// pg's own action it was: the project and the event in its journal.
    pub event: Option<(String, i64)>,
    /// Kept in f/.
    pub bytes: u64,
}

/// One step of a change. Paths are in the memory's folder, with '/'.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Item {
    /// A file overwritten: its old bytes, the new ones' digest.
    Written {
        path: String,
        old: String,
        new: String,
    },
    /// A file, or a folder with these files in it, that came to be.
    Created {
        path: String,
        files: Vec<(String, String)>,
    },
    /// A file or folder taken out, kept here.
    Removed {
        path: String,
        old: String,
    },
    Moved {
        from: String,
        to: String,
        files: Vec<(String, String)>,
    },
    /// An empty folder made, or taken out.
    Made {
        path: String,
    },
    Unmade {
        path: String,
    },
    /// A key file changed: its old value is not kept.
    Key {
        path: String,
    },
    /// A code folder's link to a project, taken out or put back.
    Unlinked {
        folder: String,
        project: String,
        used: i64,
    },
    Linked {
        folder: String,
        project: String,
        used: i64,
    },
    /// The links of a project moved to its new name.
    Renamed {
        from: String,
        to: String,
    },
}

/// A change in the trash.
#[derive(Clone, Debug)]
pub struct Entry {
    pub header: Header,
    pub dir: PathBuf,
}

/// A change going on: its folder is made with its first step.
struct Open {
    header: Header,
    /// The memory's folder and this change's.
    at: Option<(PathBuf, PathBuf)>,
    items: Vec<Item>,
    saved: u32,
}

thread_local! {
    static OPEN: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
}

/// Held while what it changes is one change.
#[must_use]
pub struct Change(usize);

/// What is changed until this is dropped is one change.
pub fn change(by: By, command: &str) -> Change {
    OPEN.with_borrow_mut(|open| {
        open.push(Open::new(by, command));
        Change(open.len() - 1)
    })
}

impl Change {
    /// Its number, once it changed something.
    pub fn number(&self) -> Option<u64> {
        OPEN.with_borrow(|open| open.get(self.0).filter(|o| o.at.is_some()).map(|o| o.header.n))
    }

    /// The project the command ran in.
    pub fn from(&self, project: &str) {
        self.header(|h| h.from = Some(project.to_string()));
    }

    /// It took back the change `of`; its number.
    pub fn undoes(&self, home: &Home, of: u64) -> Result<u64> {
        OPEN.with_borrow_mut(|open| {
            let o = open.get_mut(self.0).context("no change is open")?;
            o.header.undoes = Some(of);
            o.dir(&home.root)?;
            o.write_header();
            Ok(o.header.n)
        })
    }

    /// It is pg's own action at this event of the project's journal.
    pub fn event(&self, project: &str, seq: i64) {
        self.header(|h| h.event = Some((project.to_string(), seq)));
    }

    fn header(&self, set: impl FnOnce(&mut Header)) {
        OPEN.with_borrow_mut(|open| {
            if let Some(o) = open.get_mut(self.0) {
                set(&mut o.header);
                o.write_header();
            }
        });
    }
}

impl Drop for Change {
    fn drop(&mut self) {
        // (dropped out of order: what was opened after it ends with it)
        let mut done = OPEN.with_borrow_mut(|open| open.split_off(self.0.min(open.len())));
        while let Some(o) = done.pop() {
            o.finish();
        }
    }
}

/// Runs `f` in the change going on, or in one of its own.
fn record<T>(f: impl FnOnce(&mut Open) -> Result<T>) -> Result<T> {
    OPEN.with_borrow_mut(|open| match open.last_mut() {
        Some(o) => f(o),
        None => {
            let mut one = Open::new(By::User, "edit");
            let done = f(&mut one);
            one.finish();
            done
        }
    })
}

impl Open {
    fn new(by: By, command: &str) -> Open {
        let header = Header { by, command: command.to_string(), ..Header::default() };
        Open { header, at: None, items: Vec::new(), saved: 0 }
    }

    /// The change's folder in the memory at `root`, made when first needed.
    fn dir(&mut self, root: &Path) -> Result<PathBuf> {
        if let Some((_, dir)) = &self.at {
            return Ok(dir.clone());
        }
        let at = now();
        let (n, dir) = allocate(root, at).context("open the trash")?;
        (self.header.n, self.header.at) = (n, at);
        self.at = Some((root.to_path_buf(), dir.clone()));
        self.write_header();
        Ok(dir)
    }

    fn add(&mut self, root: &Path, item: Item) -> Result<()> {
        let dir = self.dir(root)?;
        let line = serde_json::to_string(&item)? + "\n";
        let mut log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("items.jsonl"))?;
        log.write_all(line.as_bytes())?;
        self.items.push(item);
        Ok(())
    }

    /// A free name in the change's f/.
    fn slot(&mut self, root: &Path) -> Result<String> {
        let dir = self.dir(root)?;
        std::fs::create_dir_all(dir.join("f"))?;
        loop {
            let name = format!("f/{}", self.saved);
            self.saved += 1;
            if dir.join(&name).symlink_metadata().is_err() {
                return Ok(name);
            }
        }
    }

    /// Keeps the file at `path` as it is (`clean`: its bytes with a key's
    /// value left out); where it went.
    fn keep(&mut self, root: &Path, path: &Path, clean: Option<&[u8]>) -> Result<String> {
        let name = self.slot(root)?;
        let to = self.dir(root)?.join(&name);
        match clean {
            Some(data) => atomic(&to, data, true)?,
            // a second name for the file: whatever replaces it, these bytes stay
            None if std::fs::hard_link(path, &to).is_ok() => {}
            None => {
                std::fs::copy(path, &to)?;
                std::fs::File::open(&to)?.sync_all()?;
            }
        }
        self.header.bytes += to.metadata()?.len();
        Ok(name)
    }

    /// Moves a file or folder of memory into the change's folder.
    fn move_in(&mut self, at: &Place, path: &Path) -> Result<()> {
        let name = self.slot(&at.root)?;
        let to = self.dir(&at.root)?.join(&name);
        let size = size(path);
        move_across(path, &to)?;
        if let Err(e) = self.add(&at.root, Item::Removed { path: at.rel.clone(), old: name }) {
            move_across(&to, path)?;
            return Err(e);
        }
        self.header.bytes += size;
        Ok(())
    }

    fn write_header(&self) {
        let Some((_, dir)) = &self.at else { return };
        if let Ok(text) = serde_json::to_string(&self.header) {
            // (what is kept and items.jsonl hold without it)
            let _ = atomic(&dir.join("change.json"), text.as_bytes(), false);
        }
    }

    fn finish(mut self) {
        let Some((root, dir)) = self.at.clone() else { return };
        if self.items.is_empty() && self.header.undoes.is_none() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        self.header.projects = projects_of(&self.items);
        self.header.removed = removed_by(&self.items);
        self.header.summary = summary(&self.items);
        self.write_header();
        let trash = root.join("trash");
        if let Ok(_lock) = lock(&trash) {
            let mut counter = Counter::read(&trash);
            counter.bytes += self.header.bytes;
            if counter.bytes > limits(&root).1 {
                prune(&root, &mut counter);
            }
            counter.write(&trash);
        }
    }
}

/// Before `path` in memory is written with `data`, in folders that are
/// `missing` still.
pub(super) fn before_write(at: &Place, path: &Path, data: &[u8], missing: &[PathBuf]) -> Result<()> {
    made(missing)?;
    record(|open| match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {
            let old = std::fs::read(path)?;
            if old == data {
                return Ok(());
            }
            // neither kept nor taken back: putting the old text back would
            // drop the new value for good
            if holds_keys(path, &old) || holds_keys(path, data) {
                return open.add(&at.root, Item::Key { path: at.rel.clone() });
            }
            let clean = without_keys(at, &old);
            let saved = open.keep(&at.root, path, clean.as_deref())?;
            open.add(&at.root, Item::Written { path: at.rel.clone(), old: saved, new: digest(data) })
        }
        // (the write itself says what is wrong with it)
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if holds_keys(path, data) {
                return open.add(&at.root, Item::Key { path: at.rel.clone() });
            }
            let files = vec![(String::new(), digest(data))];
            open.add(&at.root, Item::Created { path: at.rel.clone(), files })
        }
        Err(e) => Err(e.into()),
    })
}

/// Folders about to be made.
pub(super) fn made(folders: &[PathBuf]) -> Result<()> {
    for folder in folders {
        if let Some(at) = super::place_of(folder)? {
            record(|open| open.add(&at.root, Item::Made { path: at.rel }))?;
        }
    }
    Ok(())
}

/// An empty folder was taken out.
pub(super) fn unmade(folder: &Path) {
    if let Ok(Some(at)) = super::place_of(folder) {
        let _ = record(|open| open.add(&at.root, Item::Unmade { path: at.rel }));
    }
}

/// Takes a file of memory into the trash; a key file stays in memory.
pub(super) fn take(at: &Place, path: &Path) -> Result<()> {
    let m = std::fs::symlink_metadata(path)?;
    if m.is_dir() {
        bail!("{} is a folder", at.rel);
    }
    if !m.is_file() {
        return record(|open| open.move_in(at, path));
    }
    let old = std::fs::read(path)?;
    if holds_keys(path, &old) {
        return set_aside(at, path);
    }
    record(|open| match without_keys(at, &old) {
        Some(clean) => {
            let saved = open.keep(&at.root, path, Some(&clean))?;
            open.add(&at.root, Item::Removed { path: at.rel.clone(), old: saved })?;
            Ok(std::fs::remove_file(path)?)
        }
        None => open.move_in(at, path),
    })
}

/// Takes a folder of memory, with all in it, into the trash. Its key files
/// stay in memory.
pub(super) fn take_tree(at: &Place, path: &Path) -> Result<()> {
    let m = std::fs::symlink_metadata(path)?;
    if !m.is_dir() {
        return take(at, path);
    }
    let mut inside = Vec::new();
    walk(path, "", &mut inside);
    for (rel, _) in &inside {
        let file = path.join(rel);
        if std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file())
            && std::fs::read(&file).is_ok_and(|b| holds_keys(&file, &b))
            && let Some(at) = super::place_of(&file)?
        {
            set_aside(&at, &file)?;
        }
    }
    let kept = record(|open| {
        open.move_in(at, path)?;
        let dir = open.dir(&at.root)?;
        Ok(match open.items.last() {
            Some(Item::Removed { old, .. }) => Some(dir.join(old)),
            _ => None,
        })
    })?;
    // a key's value written into a note does not stay in the trash
    if let Some(kept) = kept {
        for (rel, _) in &inside {
            let file = kept.join(rel);
            let place = Place { root: at.root.clone(), rel: format!("{}/{rel}", at.rel) };
            if !std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
                continue;
            }
            if let Some(clean) = std::fs::read(&file).ok().and_then(|b| without_keys(&place, &b)) {
                atomic(&file, &clean, true)?;
            }
        }
    }
    Ok(())
}

/// A key file that was to go: moved to projects/.archive/ instead, where it
/// stays until its owner deletes it.
fn set_aside(at: &Place, path: &Path) -> Result<()> {
    let rest = at.rel.strip_prefix("projects/").unwrap_or(&at.rel);
    let rest = rest.strip_prefix(".archive/").unwrap_or(rest);
    let archive = at.root.join("projects").join(".archive");
    let mut to = archive.join(rest);
    let mut n = 2;
    while to.symlink_metadata().is_ok() {
        to = archive.join(format!("{rest}.{n}.env"));
        n += 1;
    }
    super::create_dir(to.parent().context("a folder for the key file")?)?;
    super::rename(path, &to)
}

/// Before something of memory moves: the change is there to note it, and
/// what the moved files hold.
pub(super) fn before_move(at: &Place, from: &Path) -> Result<Vec<(String, String)>> {
    record(|open| open.dir(&at.root).map(drop))?;
    Ok(tree(from))
}

pub(super) fn moved(from: Option<&Place>, to: Option<&Place>, files: Vec<(String, String)>) -> Result<()> {
    record(|open| match (from, to) {
        (Some(a), Some(b)) => open.add(&a.root, Item::Moved { from: a.rel.clone(), to: b.rel.clone(), files }),
        (None, Some(b)) => open.add(&b.root, Item::Created { path: b.rel.clone(), files }),
        // (nothing of memory moves out of it; were it, what left is not kept)
        _ => Ok(()),
    })
}

/// A folder was linked to a project.
pub fn linked(home: &Home, folder: &str, project: &str) {
    let item = Item::Linked { folder: folder.to_string(), project: project.to_string(), used: now() };
    let _ = record(|open| open.add(&home.root, item));
}

/// Links taken out of the folder links file: (folder, last used).
pub fn unlinked(home: &Home, project: &str, links: &[(String, i64)]) {
    for (folder, used) in links {
        let item = Item::Unlinked { folder: folder.clone(), project: project.to_string(), used: *used };
        let _ = record(|open| open.add(&home.root, item));
    }
}

/// The folder links of a project follow its new name.
pub fn renamed(home: &Home, from: &str, to: &str) {
    let item = Item::Renamed { from: from.to_string(), to: to.to_string() };
    let _ = record(|open| open.add(&home.root, item));
}

/// Whether a key file (`*.env`) sets something.
fn holds_keys(path: &Path, bytes: &[u8]) -> bool {
    is_key_file(path) && !crate::project::env::values(&String::from_utf8_lossy(bytes)).is_empty()
}

fn is_key_file(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().ends_with(".env"))
}

/// `bytes` with every value of its project's keys replaced by the key's
/// name; None: there is none in it.
fn without_keys(at: &Place, bytes: &[u8]) -> Option<Vec<u8>> {
    let mut parts = at.rel.strip_prefix("projects/")?.split('/');
    let mut name = parts.next()?;
    if name == ".archive" {
        name = parts.next()?;
    }
    let project = Project { name: name.to_string(), dir: at.root.join("projects").join(name) };
    let text = std::str::from_utf8(bytes).ok()?;
    let mut clean = text.to_string();
    for key in crate::project::env::load(&project) {
        // (a short value is as likely an ordinary word)
        if key.value.len() >= 8 && clean.contains(&key.value) {
            clean = clean.replace(&key.value, &format!("${}", key.name));
        }
    }
    (clean != text).then(|| clean.into_bytes())
}

/// Renames, or copies and removes where the two are on different disks.
fn move_across(from: &Path, to: &Path) -> Result<()> {
    if super::retry(|| std::fs::rename(from, to)).is_ok() {
        return Ok(());
    }
    copy_tree(from, to)?;
    if std::fs::symlink_metadata(from)?.is_dir() {
        std::fs::remove_dir_all(from)?;
    } else {
        std::fs::remove_file(from)?;
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let m = std::fs::symlink_metadata(from)?;
    if m.is_symlink() {
        return copy_link(from, to);
    }
    if m.is_file() {
        std::fs::copy(from, to)?;
        return Ok(std::fs::OpenOptions::new().write(true).open(to)?.sync_all()?);
    }
    std::fs::create_dir(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        copy_tree(&e.path(), &to.join(e.file_name()))?;
    }
    Ok(())
}

/// The same link at `to`; what it points to stays where it is.
fn copy_link(from: &Path, to: &Path) -> Result<()> {
    let target = std::fs::read_link(from)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, to)?;
    #[cfg(windows)]
    if from.is_dir() {
        std::os::windows::fs::symlink_dir(target, to)?;
    } else {
        std::os::windows::fs::symlink_file(target, to)?;
    }
    Ok(())
}

/// The files below `dir` with their paths from it, links not followed; no
/// indexes, temporary files or locks.
fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, bool)>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".pg" || name.ends_with(".tmp") {
            continue;
        }
        let rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(&e.path(), &rel, out),
            Ok(t) => out.push((rel, t.is_symlink())),
            Err(_) => {}
        }
    }
}

/// What a path holds now: the digest of a file, "l" a link, "d" a folder
/// with something in it, "-" nothing (or only indexes).
fn state_of(path: &Path) -> String {
    match std::fs::symlink_metadata(path) {
        Err(_) => "-".into(),
        Ok(m) if m.is_symlink() => "l".into(),
        Ok(m) if m.is_dir() => if only_indexes(path) { "-" } else { "d" }.into(),
        Ok(_) => std::fs::read(path).map_or_else(|_| "?".into(), |b| digest(&b)),
    }
}

/// What `path`, a file or a folder, holds: each file by its path from it
/// ("" for a file itself) and its digest. Key files are not looked into.
fn tree(path: &Path) -> Vec<(String, String)> {
    if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return if is_key_file(path) { Vec::new() } else { vec![(String::new(), state_of(path))] };
    }
    let mut files = Vec::new();
    walk(path, "", &mut files);
    files
        .into_iter()
        .filter(|(rel, _)| !is_key_file(Path::new(rel)))
        .map(|(rel, _)| {
            let state = state_of(&path.join(&rel));
            (rel, state)
        })
        .collect()
}

fn only_indexes(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|es| es.flatten().all(|e| e.file_name() == ".pg"))
}

fn size(path: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(path) else { return 0 };
    if !m.is_dir() {
        return m.len();
    }
    std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| size(&e.path())).sum()
}

fn join(path: &str, rel: &str) -> String {
    if rel.is_empty() { path.to_string() } else { format!("{path}/{rel}") }
}

/// Whether `path` is `of`, or below it.
fn under(path: &str, of: &str) -> bool {
    path.strip_prefix(of).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

// ---- what there is

/// The next number and what the trash holds, in trash/state.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Counter {
    next: u64,
    bytes: u64,
    pruned: i64,
}

impl Counter {
    fn read(trash: &Path) -> Counter {
        std::fs::read_to_string(trash.join("state"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn write(&self, trash: &Path) {
        if let Ok(text) = serde_json::to_string(self) {
            let _ = atomic(&trash.join("state"), text.as_bytes(), false);
        }
    }
}

fn lock(trash: &Path) -> Result<std::fs::File> {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(trash.join("lock"))?;
    file.lock()?;
    Ok(file)
}

/// A new change's number and folder.
fn allocate(root: &Path, at: i64) -> Result<(u64, PathBuf)> {
    let trash = root.join("trash");
    if !trash.is_dir() {
        std::fs::create_dir_all(root)?;
        // it holds copies of private notes
        match super::create_private_dir(&trash) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
    }
    let _lock = lock(&trash)?;
    let mut counter = Counter::read(&trash);
    if counter.next == 0 {
        counter.next = first_number(root);
    }
    if counter.pruned + 3600 <= at {
        prune(root, &mut counter);
        counter.pruned = at;
    }
    let time: String = crate::output::date_time(at).chars().filter(char::is_ascii_digit).collect();
    loop {
        let n = counter.next;
        counter.next += 1;
        let dir = trash.join(format!("{time}-{n}"));
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                counter.write(&trash);
                return Ok((n, dir));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

/// Past every number a journal gave pg's own actions, which pg undo took
/// before there was a trash, and past every change here.
fn first_number(root: &Path) -> u64 {
    let projects = root.join("projects");
    let journals = [projects.clone(), projects.join(".archive")]
        .iter()
        .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
        .map(|e| e.path().join(".pg").join("state.db"))
        .filter(|db| db.is_file())
        .filter_map(|db| {
            let db = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
            db.query_row("SELECT COALESCE(MAX(rowid), 0) FROM events", [], |r| r.get::<_, i64>(0)).ok()
        })
        .max()
        .unwrap_or(0);
    let changes = folders(root).last().map_or(0, |(n, _)| *n);
    changes.max(u64::try_from(journals).unwrap_or(0)) + 1
}

/// The changes' folders by number, oldest first.
fn folders(root: &Path) -> Vec<(u64, PathBuf)> {
    let mut out: Vec<(u64, PathBuf)> = std::fs::read_dir(root.join("trash"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let n = e.file_name().to_str()?.rsplit_once('-')?.1.parse().ok()?;
            Some((n, e.path()))
        })
        .collect();
    out.sort_by_key(|(n, _)| *n);
    out
}

/// (days, bytes) the trash keeps.
fn limits(root: &Path) -> (i64, u64) {
    let s = Settings::load(&Home { root: root.to_path_buf() });
    (i64::from(s.trash_days), u64::from(s.trash_mb) * 1_000_000)
}

/// Takes out what is older than the trash keeps, then the oldest while it is
/// larger. The newest stays whatever its size.
fn prune(root: &Path, counter: &mut Counter) {
    let (days, most) = limits(root);
    let cutoff = now() - days * 86_400;
    let mut kept: Vec<(u64, PathBuf)> = Vec::new();
    for (_, dir) in folders(root) {
        let header = header(&dir);
        if header.at != 0 && header.at < cutoff {
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        }
        kept.push((header.bytes, dir));
    }
    let mut total: u64 = kept.iter().map(|(b, _)| b).sum();
    let mut kept = kept.into_iter().peekable();
    while total > most
        && let Some((bytes, dir)) = kept.next()
        && kept.peek().is_some()
    {
        let _ = std::fs::remove_dir_all(&dir);
        total -= bytes;
    }
    counter.bytes = total;
}

fn header(dir: &Path) -> Header {
    std::fs::read_to_string(dir.join("change.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The steps of a change.
pub fn items(entry: &Entry) -> Vec<Item> {
    std::fs::read_to_string(entry.dir.join("items.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// What the trash holds, oldest first, what it keeps no longer taken out.
pub fn entries(home: &Home) -> Vec<Entry> {
    let trash = home.root.join("trash");
    if trash.is_dir()
        && let Ok(_lock) = lock(&trash)
    {
        let mut counter = Counter::read(&trash);
        prune(&home.root, &mut counter);
        counter.write(&trash);
    }
    folders(&home.root)
        .into_iter()
        .filter_map(|(n, dir)| {
            let mut entry = Entry { header: header(&dir), dir };
            // (stopped before it ended: from its steps)
            if entry.header.summary.is_empty() {
                let items = items(&entry);
                if items.is_empty() && entry.header.undoes.is_none() {
                    return None;
                }
                entry.header.n = n;
                entry.header.projects = projects_of(&items);
                entry.header.removed = removed_by(&items);
                entry.header.summary = summary(&items);
            }
            Some(entry)
        })
        .collect()
}

/// The changes taken back, each with the change that did it. One that took
/// back and was then taken back itself holds nothing back.
pub fn taken_back(entries: &[Entry]) -> HashMap<u64, u64> {
    let mut gone = HashMap::new();
    for e in entries.iter().rev() {
        if let Some(of) = e.header.undoes
            && !gone.contains_key(&e.header.n)
        {
            gone.insert(of, e.header.n);
        }
    }
    gone
}

/// Whether taking a change back would change anything: a key's old value is
/// not there to put back.
pub fn can_undo(entry: &Entry) -> bool {
    items(entry).iter().any(|i| !matches!(i, Item::Key { .. }))
}

/// Deletes all the trash holds, for good: how many changes and bytes.
pub fn empty(home: &Home) -> Result<(usize, u64)> {
    let trash = home.root.join("trash");
    if !trash.is_dir() {
        return Ok((0, 0));
    }
    let _lock = lock(&trash)?;
    let (mut n, mut bytes) = (0, 0);
    for (_, dir) in folders(&home.root) {
        bytes += header(&dir).bytes;
        std::fs::remove_dir_all(&dir).with_context(|| format!("delete {}", dir.display()))?;
        n += 1;
    }
    let mut counter = Counter::read(&trash);
    counter.bytes = 0;
    counter.write(&trash);
    Ok((n, bytes))
}

/// The command of a change made for an archived project that no change in
/// the trash holds: one from before 2.0.8, or from longer ago than it keeps.
pub const ADOPTED: &str = "rm (archived earlier)";

/// The change that took out the project called `name`, when one holds: its
/// number and when (not known for one archived before 2.0.8).
pub fn removal(home: &Home, name: &str) -> Result<Option<(u64, Option<i64>)>> {
    adopt(home)?;
    let all = entries(home);
    let gone = taken_back(&all);
    Ok(all
        .iter()
        .rev()
        .find(|e| !gone.contains_key(&e.header.n) && e.header.removed.iter().any(|p| p == name))
        .map(|e| (e.header.n, (e.header.command != ADOPTED).then_some(e.header.at))))
}

/// Projects archived with no change in the trash (before 2.0.8, or longer
/// ago than it keeps) get one, so that pg undo lists and brings them back.
pub fn adopt(home: &Home) -> Result<()> {
    let archive = home.projects_dir().join(".archive");
    let Ok(archived) = std::fs::read_dir(&archive) else { return Ok(()) };
    let known: HashSet<String> = entries(home)
        .iter()
        .flat_map(items)
        .filter_map(|i| match i {
            Item::Moved { to, .. } => Some(to),
            _ => None,
        })
        .collect();
    for dir in archived.flatten().map(|e| e.path()).filter(|p| p.is_dir() && !is_link(p)) {
        let Some(folder) = dir.file_name().map(|f| f.to_string_lossy().into_owned()) else { continue };
        let rel = format!("projects/.archive/{folder}");
        let mut inside = Vec::new();
        walk(&dir, "", &mut inside);
        if known.contains(&rel) || !(dir.join(".pg").is_dir() || inside.iter().any(|(f, _)| f.ends_with(".md"))) {
            continue;
        }
        // its name: its key file's, else the folder's without the number a
        // second archive of the name got
        let name = inside
            .iter()
            .find_map(|(f, _)| f.strip_suffix(".env").filter(|n| !n.contains('/')).map(str::to_string))
            .unwrap_or_else(|| match folder.rsplit_once('-') {
                Some((name, n)) if n.parse::<u32>().is_ok() => name.to_string(),
                _ => folder.clone(),
            });
        let _change = change(By::Pg, ADOPTED);
        let item = Item::Moved { from: format!("projects/{name}"), to: rel, files: tree(&dir) };
        record(|open| open.add(&home.root, item))?;
    }
    Ok(())
}

// ---- what a change did, in words

fn project_of(path: &str) -> Option<&str> {
    let mut parts = path.strip_prefix("projects/")?.split('/');
    match parts.next()? {
        ".archive" => parts.next(),
        name => Some(name),
    }
}

/// A project's own folder in memory.
fn project_folder(path: &str) -> Option<&str> {
    path.strip_prefix("projects/").filter(|name| !name.contains('/') && !name.starts_with('.'))
}

fn paths(item: &Item) -> Vec<&str> {
    match item {
        Item::Written { path, .. }
        | Item::Created { path, .. }
        | Item::Removed { path, .. }
        | Item::Made { path }
        | Item::Unmade { path }
        | Item::Key { path } => vec![path],
        Item::Moved { from, to, .. } => vec![from, to],
        _ => Vec::new(),
    }
}

fn projects_of(items: &[Item]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let named = match item {
            Item::Unlinked { project, .. } | Item::Linked { project, .. } => vec![project.as_str()],
            Item::Renamed { from, to } => vec![from.as_str(), to.as_str()],
            item => paths(item).into_iter().filter_map(project_of).collect(),
        };
        for name in named {
            if !out.iter().any(|p| p == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

/// The projects a change took out.
fn removed_by(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .filter_map(|i| match i {
            Item::Removed { path, .. } => project_folder(path),
            Item::Moved { from, to, .. } if project_folder(to).is_none() => project_folder(from),
            _ => None,
        })
        .map(str::to_string)
        .collect()
}

/// The projects taking a change back would take out: those it made or
/// brought back.
pub fn made_by(entry: &Entry) -> Vec<String> {
    items(entry)
        .iter()
        .filter_map(|i| match i {
            Item::Made { path } | Item::Created { path, .. } => project_folder(path),
            Item::Moved { from, to, .. } if project_folder(from).is_none() => project_folder(to),
            _ => None,
        })
        .map(str::to_string)
        .collect()
}

/// A path in memory as it is said: "shop/notes/vat".
fn said(path: &str) -> String {
    if path.starts_with("user/") || path.starts_with(".personal") || path == "preferences.md" {
        return "your memory".into();
    }
    let path = path.strip_prefix("projects/").unwrap_or(path);
    path.strip_suffix(".md").unwrap_or(path).to_string()
}

fn archived(path: &str) -> bool {
    path.split('/').any(|p| p == ".archive")
}

/// One line on what a change did.
fn summary(items: &[Item]) -> String {
    let removed = removed_by(items);
    if !removed.is_empty() {
        return format!("removed project {}", removed.join(", "));
    }
    let new: Vec<&str> =
        items.iter().filter_map(|i| if let Item::Made { path } = i { project_folder(path) } else { None }).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = new.iter().map(|p| format!("new project {p}")).collect();
    for item in items {
        let (path, phrase) = match item {
            Item::Written { path, .. } => (path, format!("{} changed", said(path))),
            Item::Created { path, .. } => (path, format!("{} new", said(path))),
            Item::Removed { path, .. } => (path, format!("{} removed", said(path))),
            Item::Moved { from, to, .. } if archived(to) && !archived(from) => {
                (from, format!("{} removed", said(from)))
            }
            Item::Moved { from, to, .. } if archived(from) => (to, format!("{} back", said(to))),
            Item::Moved { from, to, .. } => (from, format!("{} -> {}", said(from), said(to))),
            Item::Key { path } => (path, format!("a key in {}", project_of(path).unwrap_or("memory"))),
            _ => continue,
        };
        // (what a new project starts with is said by "new project")
        let started = project_of(path).is_some_and(|p| new.contains(&p))
            && (is_key_file(Path::new(path)) || path.ends_with("/project.md"));
        if !started && seen.insert(said(path)) {
            out.push(phrase);
        }
    }
    let more = out.len().saturating_sub(3);
    out.truncate(3);
    match (out.is_empty(), more) {
        (true, _) => "folder links".into(),
        (false, 0) => out.join(", "),
        (false, n) => format!("{} and {n} more", out.join(", ")),
    }
}

// ---- what a command replaced

/// The lines of `old`'s text that `new` no longer has: the two counts, when
/// any is gone. Properties and empty lines are not counted.
pub fn lines_lost(old: &str, new: &str) -> Option<(usize, usize)> {
    let body = |t: &str| -> Vec<String> {
        crate::note::Note::parse(t).body.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
    };
    let (old, new) = (body(old), body(new));
    let mut left: HashMap<&str, usize> = HashMap::new();
    for l in &new {
        *left.entry(l.as_str()).or_default() += 1;
    }
    let lost = old.iter().any(|l| match left.get_mut(l.as_str()) {
        Some(n) if *n > 0 => {
            *n -= 1;
            false
        }
        _ => true,
    });
    lost.then_some((old.len(), new.len()))
}

/// What the change going on replaced in `path`, for its answer: "14 lines
/// -> 1; pg undo". None: nothing that was there is gone.
pub fn replaced(path: &Path) -> Option<String> {
    let at = super::place_of(path).ok()??;
    let (dir, old) = OPEN.with_borrow(|open| {
        let o = open.last()?;
        let (_, dir) = o.at.as_ref()?;
        let old = o.items.iter().find_map(|i| match i {
            Item::Written { path, old, .. } if *path == at.rel => Some(old.clone()),
            _ => None,
        })?;
        Some((dir.clone(), old))
    })?;
    let old = std::fs::read_to_string(dir.join(old)).ok()?;
    let new = std::fs::read_to_string(path).ok()?;
    lost_said(&old, &new)
}

/// [`replaced`], from the two texts. A one-line text rewritten is what
/// "updated" says already.
pub fn lost_said(old: &str, new: &str) -> Option<String> {
    let (a, b) = lines_lost(old, new)?;
    if a == 1 && b == 1 {
        return None;
    }
    Some(format!("{a} {} -> {b}; pg undo", if a == 1 { "line" } else { "lines" }))
}

// ---- taking a change back

/// A file that changed since the change that is to be taken back.
pub struct Conflict {
    /// As it is said.
    pub path: String,
    /// What taking the change back would put there; None: nothing.
    pub was: Option<Vec<u8>>,
    /// What is there now; None: nothing.
    pub now: Option<Vec<u8>>,
    /// The copy kept of what was there.
    pub kept: Option<PathBuf>,
    pub key_file: bool,
}

/// The files that are not as the change left them.
pub fn conflicts(home: &Home, entry: &Entry) -> Vec<Conflict> {
    let items = items(entry);
    // path -> what the change left there, and the copy that would go back
    let mut left: BTreeMap<String, (String, Option<PathBuf>)> = BTreeMap::new();
    let mut trees: Vec<String> = Vec::new();
    let forget = |left: &mut BTreeMap<String, (String, Option<PathBuf>)>, of: &str| {
        left.retain(|p, _| !under(p, of));
    };
    for item in &items {
        match item {
            Item::Written { path, old, new } => {
                let kept = left.get(path).and_then(|(_, k)| k.clone()).or_else(|| Some(entry.dir.join(old)));
                left.insert(path.clone(), (new.clone(), kept));
            }
            Item::Created { path, files } => {
                if !matches!(files.as_slice(), [(rel, _)] if rel.is_empty()) {
                    trees.push(path.clone());
                }
                for (rel, state) in files {
                    left.entry(join(path, rel)).or_insert((state.clone(), None)).0 = state.clone();
                }
            }
            Item::Removed { path, old } => {
                forget(&mut left, path);
                left.insert(path.clone(), ("-".into(), Some(entry.dir.join(old))));
            }
            Item::Moved { from, to, files } => {
                forget(&mut left, from);
                for t in &mut trees {
                    if under(t, from) {
                        *t = format!("{to}{}", &t[from.len()..]);
                    }
                }
                let folder = !matches!(files.as_slice(), [(rel, _)] if rel.is_empty());
                if folder {
                    trees.push(to.clone());
                }
                left.insert(from.clone(), ("-".into(), Some(home.root.join(to))));
                for (rel, state) in files {
                    left.insert(join(to, rel), (state.clone(), None));
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let conflict = |path: &str, kept: Option<PathBuf>| Conflict {
        path: said(path),
        was: kept.as_ref().and_then(|k| std::fs::read(k).ok()),
        now: std::fs::read(home.root.join(path)).ok(),
        kept,
        key_file: is_key_file(Path::new(path)),
    };
    for (path, (state, kept)) in &left {
        // (a key file's text is not what a change is about)
        if is_key_file(Path::new(path)) && !matches!(state.as_str(), "-") {
            continue;
        }
        let now = state_of(&home.root.join(path));
        // (already as it would be put back: nothing is lost)
        if now != *state && kept.as_ref().is_none_or(|k| !k.is_file() || state_of(k) != now) {
            out.push(conflict(path, kept.clone()));
        }
    }
    // files added to a folder since
    for folder in &trees {
        for (rel, _) in tree(&home.root.join(folder)) {
            let path = join(folder, &rel);
            if !rel.is_empty() && !left.contains_key(&path) {
                out.push(conflict(&path, None));
            }
        }
    }
    out
}

/// Takes a change back, as a change of its own: its number. Stopped half
/// way, what it did is a change like any other.
pub fn apply(home: &Home, entry: &Entry) -> Result<Option<u64>> {
    let undo = change(By::User, "undo");
    let root = &home.root;
    let done = items(entry);
    for item in done.iter().rev() {
        match item {
            Item::Written { path, old, .. } => {
                let data = std::fs::read(entry.dir.join(old)).with_context(|| format!("read the copy of {path}"))?;
                let to = root.join(path);
                if path.starts_with("user/") {
                    super::write_private(&to, &data)?;
                } else {
                    super::write(&to, &data)?;
                }
            }
            Item::Created { path, .. } => {
                let at = root.join(path);
                match std::fs::symlink_metadata(&at) {
                    Ok(m) if m.is_dir() => super::remove_tree(&at)?,
                    Ok(_) => super::remove(&at)?,
                    Err(_) => {}
                }
            }
            Item::Removed { path, old } => bring_back(&entry.dir.join(old), &root.join(path))?,
            Item::Moved { from, to, .. } => {
                let (from, to) = (root.join(from), root.join(to));
                if to.symlink_metadata().is_err() {
                    continue;
                }
                // a background pg may have made the folder's indexes again
                if from.is_dir() && only_indexes(&from) {
                    super::remove_tree(&from)?;
                }
                super::create_dir(from.parent().context("a folder to move back into")?)?;
                super::rename(&to, &from)?;
            }
            Item::Made { path } => {
                let at = root.join(path);
                if at.is_dir() && only_indexes(&at) {
                    if at.join(".pg").exists() {
                        super::remove_tree(&at)?;
                    } else {
                        super::remove_empty_dir(&at);
                    }
                }
            }
            Item::Unmade { path } => super::create_dir(&root.join(path))?,
            Item::Unlinked { folder, project, used } => Links::restore(home, folder, project, *used)?,
            Item::Linked { folder, project, .. } => {
                Links::unlink(home, project, Some(std::slice::from_ref(folder)))?;
            }
            Item::Renamed { from, to } => Links::rename_project(home, to, from)?,
            Item::Key { .. } => {}
        }
    }
    undo.undoes(home, entry.header.n).map(Some)
}

/// The projects whose folder a change moves, makes or takes out: no lock of
/// theirs can be held while it is taken back.
pub fn moves_whole(entry: &Entry) -> HashSet<String> {
    items(entry)
        .iter()
        .flat_map(|i| match i {
            Item::Moved { from, to, .. } => vec![project_folder(from), project_folder(to)],
            Item::Made { path } | Item::Created { path, .. } | Item::Removed { path, .. } => vec![project_folder(path)],
            _ => Vec::new(),
        })
        .flatten()
        .map(str::to_string)
        .collect()
}

/// Puts back a copy of what was taken out to `kept`: the change that holds
/// it can then be taken back again, after its undo was undone.
fn bring_back(kept: &Path, to: &Path) -> Result<()> {
    if to.is_dir() && only_indexes(to) {
        super::remove_tree(to)?;
    }
    super::create_dir(to.parent().context("a folder to put it back into")?)?;
    let at = guard(to, false)?.context("a place in memory")?;
    if to.symlink_metadata().is_ok() {
        bail!("{} is there again", said(&at.rel));
    }
    let files = tree(kept);
    record(|open| open.dir(&at.root).map(drop))?;
    if let Err(e) = copy_tree(kept, to) {
        // nothing was there before: no half of it stays
        let _ = match to.symlink_metadata() {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(to),
            _ => std::fs::remove_file(to),
        };
        return Err(e);
    }
    record(|open| open.add(&at.root, Item::Created { path: at.rel.clone(), files }))
}
