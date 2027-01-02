//! pg's own copy of itself, where no package manager takes it away:
//! `~/.local/share/paragma` (Windows: `%LOCALAPPDATA%\paragma`) with
//! `versions/<version>/pg` and `bin/pg`, the one in use. Hooks and apps run
//! `bin/pg`: an update that takes the npm package's program out, with install
//! scripts off or without a network, stops none of them.
//!
//! Not below `~/.paragma`: an agent may be let write there, and would then
//! write what it runs.

#![allow(clippy::disallowed_methods, reason = "pg's own program files, outside memory")]

use crate::sync::format::numbers;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const NAME: &str = if cfg!(windows) { "pg.exe" } else { "pg" };
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Versions kept: the one in use and the one before.
const KEPT: usize = 2;

/// Where pg keeps its programs.
pub fn folder() -> PathBuf {
    let set = |var: &str| std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = if cfg!(windows) { set("LOCALAPPDATA") } else { set("XDG_DATA_HOME") };
    base.unwrap_or_else(|| crate::agents::home().join(".local").join("share")).join("paragma")
}

/// The path hooks and apps run, when there is a program.
pub fn fixed() -> Option<PathBuf> {
    Some(folder().join("bin").join(NAME)).filter(|p| p.is_file())
}

/// The program a hook or an app is to run: the one that stays, for a pg a
/// package manager put where it is, else this very one (built by hand, or a
/// plugin's own).
pub fn to_run() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let real = exe.canonicalize().unwrap_or_else(|_| exe.clone());
    if real.starts_with(folder().canonicalize().unwrap_or_else(|_| folder())) {
        return Ok(fixed().unwrap_or(exe));
    }
    if !managed(&real) {
        return Ok(exe);
    }
    match settle(&real) {
        Ok(path) => Ok(path),
        // it runs from where it is, as before
        Err(e) => {
            eprintln!("pg: could not keep a copy of itself in {}: {e:#}", folder().display());
            Ok(exe)
        }
    }
}

/// Whether npm (pnpm, yarn, bun) keeps this program: they take it out.
fn managed(exe: &Path) -> bool {
    let parts: Vec<_> = exe.components().map(|c| c.as_os_str().to_string_lossy()).collect();
    parts.iter().any(|p| p == "node_modules")
}

/// Keeps this version and makes it the one in use, unless a newer one is.
fn settle(exe: &Path) -> Result<PathBuf> {
    let fixed = folder().join("bin").join(NAME);
    let now = in_use();
    if now.as_deref() == Some(VERSION) && fixed.is_file() {
        return Ok(fixed);
    }
    if now.is_some_and(|v| numbers(&v) > numbers(VERSION)) && fixed.is_file() {
        return Ok(fixed);
    }
    let dir = folder().join("versions").join(VERSION);
    std::fs::create_dir_all(&dir).with_context(|| format!("make the folder {}", dir.display()))?;
    let kept = dir.join(NAME);
    let whole = |p: &Path| matches!((p.metadata(), exe.metadata()), (Ok(a), Ok(b)) if a.len() == b.len());
    if !whole(&kept) {
        let tmp = dir.join(format!("{}.tmp", std::process::id()));
        // the same file under a second name where the disk is the same one
        if std::fs::hard_link(exe, &tmp).is_err() {
            std::fs::copy(exe, &tmp)?;
            std::fs::File::options().write(true).open(&tmp)?.sync_all()?;
        }
        std::fs::rename(&tmp, &kept).or_else(|e| if whole(&kept) { Ok(()) } else { Err(e) })?;
    }
    switch(VERSION)?;
    prune();
    Ok(fixed)
}

/// Makes a kept version the one in use, once it has answered: the one in use
/// stays when it does not.
fn switch(version: &str) -> Result<()> {
    let kept = folder().join("versions").join(version).join(NAME);
    let said = Command::new(&kept).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output();
    if !said.is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains(version)) {
        bail!("pg {version} does not run from {}", kept.display());
    }
    let bin = folder().join("bin");
    std::fs::create_dir_all(&bin)?;
    let (fixed, tmp) = (bin.join(NAME), bin.join(format!("{}.tmp", std::process::id())));
    let _ = std::fs::remove_file(&tmp);
    #[cfg(unix)]
    std::os::unix::fs::symlink(Path::new("..").join("versions").join(version).join(NAME), &tmp)?;
    #[cfg(windows)]
    {
        if std::fs::hard_link(&kept, &tmp).is_err() {
            std::fs::copy(&kept, &tmp)?;
        }
        // one that runs cannot be written over, but it can be called something else
        let aside = bin.join(format!("pg.{}.old", std::process::id()));
        let _ = std::fs::rename(&fixed, aside);
        for e in std::fs::read_dir(&bin).into_iter().flatten().flatten() {
            if e.path().extension().is_some_and(|x| x == "old") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    std::fs::rename(&tmp, &fixed)?;
    std::fs::write(bin.join("version"), version)?;
    Ok(())
}

/// The version in use.
pub fn in_use() -> Option<String> {
    let text = std::fs::read_to_string(folder().join("bin").join("version")).ok()?;
    Some(text.trim().to_string()).filter(|v| !v.is_empty())
}

/// The versions kept, newest first.
fn versions() -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(folder().join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join(NAME).is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    all.sort_by_key(|v| std::cmp::Reverse(numbers(v)));
    all
}

fn prune() {
    let now = in_use();
    let others = versions().into_iter().filter(|v| Some(v) != now.as_ref());
    for old in others.skip(KEPT - 1) {
        let _ = std::fs::remove_dir_all(folder().join("versions").join(old));
    }
}

/// Hooks and apps run the version before this one again: which.
pub fn back() -> Result<String> {
    let now = in_use().context("pg keeps no copy of itself here (it was not installed with npm)")?;
    let before = versions().into_iter().find(|v| numbers(v) < numbers(&now));
    let before = before.with_context(|| format!("no version before {now} is kept"))?;
    switch(&before)?;
    Ok(before)
}

/// What hooks run, and whether `pg` in a terminal is this program: a line for
/// pg setup --check each.
pub fn state() -> Vec<(bool, String)> {
    let mut out = Vec::new();
    if let Some(now) = in_use() {
        let before = versions().into_iter().find(|v| numbers(v) < numbers(&now));
        let before = before.map(|v| format!("; {v} is kept: pg setup --back")).unwrap_or_default();
        out.push((
            fixed().is_some(),
            format!("hooks and apps run pg {now} ({}){before}", folder().join("bin").display()),
        ));
    }
    if let Some(other) = other_pg() {
        out.push((
            false,
            format!(
                "{} is another program called pg, and a terminal finds it first: use paragma instead of pg",
                other.display()
            ),
        ));
    }
    out
}

/// The first pg in $PATH, when it is not this program (PostgreSQL and
/// util-linux have one).
fn other_pg() -> Option<PathBuf> {
    let first = std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(NAME)).find(|p| p.is_file())?;
    let out = Command::new(&first).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let said = String::from_utf8_lossy(&out.stdout);
    // ours says "pg 2.0.8" and nothing else
    let ours = said.trim().strip_prefix("pg ").is_some_and(|v| v.split('.').count() == 3 && !v.contains(' '));
    (!ours).then_some(first)
}
