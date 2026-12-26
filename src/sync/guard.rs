//! What a sync does not do by itself: take out most of the memory at once,
//! take a key file from the other side, or run from a folder the memory was
//! copied to.
//!
//! The owner goes on from their own terminal: `pg sync now --remove` or
//! `--bring-back`, and `pg sync here` in a folder moved on purpose.

use super::{Config, Status, dir, history};
use crate::project::Home;
use crate::project::files::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// More of the files than this share gone from one side at once, of more
/// than `MASS` files, is not taken as deleted: a cloud folder emptied by
/// its program, a disk not there, a copy that lost files, are said instead.
const MASS_SHARE: f64 = 0.5;
const MASS: usize = 10;
/// Files a message names.
const NAMED: usize = 5;

/// What the owner said about files gone from one side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Removals {
    /// Nothing: many at once stop the sync, key files stay.
    #[default]
    Ask,
    /// Gone on purpose: taken out on the other side too.
    Take,
    /// They come back to the side that lost them.
    Back,
}

/// A sync that stopped before taking out most of the memory.
#[derive(Debug)]
pub struct Stopped(String);

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Stopped {}

/// Stops a sync that would take out most of the memory. `all`: the files as
/// of the last sync; `gone`: those `side` no longer has (not the key files
/// that stay anyway); `came`: the files new there, where moved ones went.
pub(super) fn check(all: usize, gone: &[String], came: usize, side: &str) -> Result<(), Stopped> {
    let n = gone.len().saturating_sub(came);
    if all <= MASS || n as f64 <= all as f64 * MASS_SHARE {
        return Ok(());
    }
    Err(Stopped(format!(
        "{n} of the memory's {all} files are gone from {side} since the last sync ({}): nothing was sent or brought in. Only you go on, in your own terminal: pg sync now --remove takes them out on both sides, pg sync now --bring-back copies them back",
        named(gone.iter())
    )))
}

/// "a, b, c and 4 more".
fn named<'a>(files: impl ExactSizeIterator<Item = &'a String>) -> String {
    let all = files.len();
    let some = files.take(NAMED).map(String::as_str).collect::<Vec<_>>().join(", ");
    if all > NAMED { format!("{some} and {} more", all - NAMED) } else { some }
}

// ---------- key files ----------

fn values(bytes: &[u8]) -> Vec<(String, String)> {
    crate::project::env::values(&String::from_utf8_lossy(bytes))
}

/// Whether `now` loses a key file that was `was`: taken out, or left with no
/// key at all. A changed or removed line is an ordinary change.
pub(super) fn drops_keys(was: &[u8], now: Option<&[u8]>) -> bool {
    now.is_none_or(|now| !values(was).is_empty() && values(now).is_empty())
}

/// Whether the key file `was` went to one of the files new beside it: the
/// same file, or one with all its keys. Each new file stands for one.
pub(super) fn moved(was: &[u8], came: &mut Vec<Vec<u8>>) -> bool {
    let keys = values(was);
    let has_all = |c: &Vec<u8>| {
        let there = values(c);
        !keys.is_empty() && keys.iter().all(|k| there.contains(k))
    };
    let at = came.iter().position(|c| c == was).or_else(|| came.iter().position(has_all));
    at.map(|i| came.swap_remove(i)).is_some()
}

/// The key files a sync left on one side only, in `<home>/git/keys.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Kept {
    /// Taken out elsewhere and kept here: not sent again while the file
    /// still has this fingerprint (a git clone's; a folder has its base).
    pub here: BTreeMap<String, u64>,
    /// Gone here and kept in the place: said already.
    pub there: BTreeSet<String>,
}

impl Kept {
    pub fn load(home: &Home) -> Kept {
        std::fs::read_to_string(dir(home).join("keys.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home: &Home) -> anyhow::Result<()> {
        write_atomic(&dir(home).join("keys.json"), serde_json::to_string(self)?.as_bytes())
    }
}

/// The key files gone here that a sync left in `place`: said the first time.
pub(super) fn kept_there(home: &Home, there: BTreeSet<String>, place: &str) -> anyhow::Result<()> {
    let mut kept = Kept::load(home);
    if kept.there == there {
        return Ok(());
    }
    let new: Vec<&String> = there.difference(&kept.there).collect();
    if !new.is_empty() {
        let (files, them) =
            (named(new.into_iter()), "pg sync now --remove takes them out there, --bring-back copies them back");
        tell(home, &format!("key files gone here are kept in {place}: {files} ({them})"));
    }
    kept.there = there;
    kept.save(home)
}

/// Key files newly taken out of `place` that stay here: said.
pub(super) fn kept_here(home: &Home, new: &[String], place: &str) {
    if !new.is_empty() {
        tell(home, &format!("key files taken out of {place} are kept here: {}", named(new.iter())));
    }
}

// ---------- what is said once ----------

/// Keeps a line for the next conversation (or `pg sync now`) to say, once.
fn tell(home: &Home, line: &str) {
    history::add(home, line, true);
    let path = dir(home).join("notices");
    let mut all = std::fs::read_to_string(&path).unwrap_or_default();
    all.push_str(line);
    all.push('\n');
    let _ = write_atomic(&path, all.as_bytes());
}

/// The lines waiting to be said, taken out.
pub fn take_notices(home: &Home) -> Vec<String> {
    let path = dir(home).join("notices");
    let Ok(all) = std::fs::read_to_string(&path) else { return Vec::new() };
    let _ = crate::safe::remove(&path);
    all.lines().map(str::to_string).collect()
}

/// What a conversation that starts is told about the sync.
pub fn brief_lines(home: &Home) -> Vec<String> {
    if Config::load(home).is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(line) = copied(home) {
        out.push(line);
    } else {
        let s = Status::load(home);
        if s.stopped {
            out.push(format!("sync stopped: {}", s.error));
        }
    }
    out.extend(take_notices(home));
    out
}

// ---------- the folder the sync was set up in ----------

fn folder_file(home: &Home) -> std::path::PathBuf {
    dir(home).join("folder")
}

/// The memory's folder, written one way.
fn folder_now(home: &Home) -> String {
    let real = std::fs::canonicalize(&home.root).unwrap_or_else(|_| home.root.clone());
    real.to_string_lossy().into_owned()
}

/// The sync is this folder's from now on.
pub fn bind(home: &Home) -> anyhow::Result<()> {
    write_atomic(&folder_file(home), folder_now(home).as_bytes())
}

/// A sync set up before pg kept its folder: the folder it is in now.
pub fn adopt(home: &Home) {
    if !folder_file(home).exists() && Config::load(home).is_some() {
        let _ = bind(home);
    }
}

/// Said in a folder the memory was copied or moved to: it does not sync.
pub fn copied(home: &Home) -> Option<String> {
    let was = std::fs::read_to_string(folder_file(home)).ok()?;
    let was = was.trim();
    if was.is_empty() || was == folder_now(home) || Config::load(home).is_none() {
        return None;
    }
    Some(format!(
        "not syncing: sync was set up in {was}, and this memory is a copy or was moved (moved on purpose: pg sync here, in your own terminal)"
    ))
}
