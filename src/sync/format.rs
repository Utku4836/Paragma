//! How the memory is kept on disk, as a number, so that computers with
//! different versions of pg can share one memory: a pg never changes a
//! memory kept in a way it does not know, and says what to update.
//!
//! The number is in two places: the marker of a synced memory ("paragma"),
//! with the newest pg that keeps it ("pg"), and `<home>/format` on this
//! computer (no file: 1). A step that changes how the notes are kept copies
//! the whole memory to `<home>/backup/` before it starts.

use crate::project::{Home, files::write_atomic};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// This pg's version.
const HERE: &str = env!("CARGO_PKG_VERSION");
/// How to get a newer one.
const UPDATE: &str = "npm install -g paragma@latest";

type Step = fn(&Home) -> Result<()>;
/// The steps, in order: step `i` moves the notes from format `i + 1` to
/// `i + 2`. Only add steps at the end; each one can be run again after it
/// was cut short.
const STEPS: &[Step] = &[];
/// The format this pg writes.
pub const FORMAT: i64 = STEPS.len() as i64 + 1;

/// "0.2.10" -> [0, 2, 10], to compare versions; a suffix such as "-rc.1" is
/// left out.
pub fn numbers(version: &str) -> Vec<u64> {
    version.split('-').next().unwrap_or("").split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

// ---------- the marker of a synced memory ----------

/// The memory is kept in a way this pg does not know.
#[derive(Debug)]
pub struct Newer {
    pub format: i64,
    pub pg: String,
}

impl std::fmt::Display for Newer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let by = if self.pg.is_empty() { String::new() } else { format!(" (pg {})", self.pg) };
        write!(
            f,
            "a newer Paragma{by} on another computer changed how this memory is kept; pg {HERE} does not know it. \
             Nothing was changed or sent. Update: {UPDATE}"
        )
    }
}

impl std::error::Error for Newer {}

fn format_of(marker: &Value) -> i64 {
    marker["paragma"].as_i64().unwrap_or(1)
}

fn pg_of(marker: &Value) -> &str {
    marker["pg"].as_str().unwrap_or("")
}

/// Stops before anything of a memory this pg does not know is touched.
pub fn check_marker(marker: &Value) -> Result<()> {
    if format_of(marker) > FORMAT {
        return Err(Newer { format: format_of(marker), pg: pg_of(marker).to_string() }.into());
    }
    Ok(())
}

/// The newest pg that keeps the memory, this one included.
pub fn newest(marker: Option<&Value>) -> String {
    let there = marker.map_or("", pg_of);
    if numbers(there) > numbers(HERE) { there.to_string() } else { HERE.to_string() }
}

/// The marker does not name this pg, or a newer one, yet.
pub fn behind(marker: &Value) -> bool {
    format_of(marker) < FORMAT || newest(Some(marker)) != pg_of(marker)
}

/// The marker's text; `was`: the one it takes the place of.
pub fn marker_text(was: Option<&Value>, id: &str, env: bool, env_at: i64, moved_to: Option<Value>) -> Result<String> {
    let mut v = json!({ "paragma": FORMAT, "pg": newest(was), "id": id, "env": env, "env_at": env_at });
    if let Some(to) = moved_to {
        v["moved_to"] = to;
    }
    Ok(serde_json::to_string_pretty(&v)? + "\n")
}

/// Two computers changed the marker at once: the .env setting changed last,
/// the newer format and pg, and where the memory went when either says so.
pub fn join_markers(ours: &[u8], theirs: &[u8]) -> Result<Vec<u8>> {
    let read = |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).context("read the memory's marker");
    let (Ok(ours), Ok(theirs)) = (read(ours), read(theirs)) else {
        // one of them is damaged: the one that can be read
        return Ok(if read(theirs).is_ok() { theirs.to_vec() } else { ours.to_vec() });
    };
    let at = |v: &Value| v["env_at"].as_i64().unwrap_or(0);
    let (mut joined, other) = if at(&theirs) > at(&ours) { (theirs, ours) } else { (ours, theirs) };
    if format_of(&other) > format_of(&joined) {
        joined["paragma"] = other["paragma"].clone();
    }
    if numbers(pg_of(&other)) > numbers(pg_of(&joined)) {
        joined["pg"] = other["pg"].clone();
    }
    for key in ["id", "moved_to"] {
        let empty = |v: &Value| v.is_null() || v.as_str() == Some("");
        if empty(&joined[key]) && !empty(&other[key]) {
            joined[key] = other[key].clone();
        }
    }
    if let Some(o) = joined.as_object_mut() {
        o.retain(|key, v| key != "moved_to" || !v.is_null());
    }
    Ok((serde_json::to_string_pretty(&joined)? + "\n").into_bytes())
}

/// A line for people and agents when another computer keeps this memory
/// with a newer pg than this one.
pub fn newer_line(status: &super::Status) -> Option<String> {
    if status.format > FORMAT {
        return Some(format!(
            "this memory does not sync here now: another computer keeps it in a newer way (pg {}; this is {HERE}). \
             Nothing is lost; update: {UPDATE}",
            status.pg
        ));
    }
    (numbers(&status.pg) > numbers(HERE))
        .then(|| format!("another computer keeps this memory with pg {} (this is {HERE}); update: {UPDATE}", status.pg))
}

// ---------- this computer's memory ----------

fn path(home: &Home) -> PathBuf {
    home.root.join("format")
}

fn found(home: &Home) -> Result<i64> {
    match super::fsx::read_optional(path(home))? {
        None => Ok(1),
        Some(bytes) => String::from_utf8_lossy(&bytes)
            .trim()
            .parse()
            .with_context(|| format!("{} does not hold a number", path(home).display())),
    }
}

/// Before a command touches the memory: one kept by a newer pg is left
/// alone, one kept by an older pg is brought up to this one.
pub fn ready(home: &Home) -> Result<()> {
    ready_with(home, STEPS)
}

fn ready_with(home: &Home, steps: &[Step]) -> Result<()> {
    let knows = steps.len() as i64 + 1;
    let now = found(home)?;
    if now > knows {
        bail!(
            "this memory is kept by a newer Paragma (format {now}; pg {HERE} knows {knows}); nothing was changed. \
             Update: {UPDATE}"
        );
    }
    if now == knows || !home.root.is_dir() {
        return Ok(());
    }
    // no notes yet: nothing to move or to copy
    if home.projects().is_empty() {
        return write_atomic(&path(home), knows.to_string().as_bytes());
    }
    // no sync, and no other pg moving it, meanwhile
    let _sync = super::SyncLock::take(home, std::time::Duration::from_secs(120))?;
    let now = found(home)?.max(1);
    if now >= knows {
        return Ok(());
    }
    let copy = backup(home, now)?;
    for (i, step) in steps.iter().enumerate().skip(now as usize - 1) {
        step(home).with_context(|| {
            format!("bring the memory to format {} (a copy of it as it was: {})", i + 2, copy.display())
        })?;
        write_atomic(&path(home), (i + 2).to_string().as_bytes())?;
    }
    eprintln!("pg: brought your memory up to this version; a copy of it as it was: {}", copy.display());
    Ok(())
}

/// The whole memory as it is, checked. One made for the same step before
/// (it was cut short) holds the memory from before it: kept.
fn backup(home: &Home, format: i64) -> Result<PathBuf> {
    let copy = home.root.join("backup").join(format!("before-format-{}.zip", format + 1));
    if copy.is_file() && usable(&copy) {
        return Ok(copy);
    }
    super::backup::write(home, &copy, true).context("copy the memory before changing how it is kept")?;
    if !usable(&copy) {
        bail!("the copy {} cannot be read back: nothing was changed", copy.display());
    }
    Ok(copy)
}

fn usable(copy: &Path) -> bool {
    super::backup::read_checked(copy).is_ok()
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/sync/format.rs"]
mod tests;
