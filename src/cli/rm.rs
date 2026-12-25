//! pg rm: take a note, a rule, a folder or a project out of memory.
//!
//! ```text
//! pg rm e45                 a note, by id or path
//! pg rm r3                  one rule (its line leaves rules.md)
//! pg rm physics/            a folder
//! pg rm old-project         a project
//! pg rm e45 --hard          gone for good
//! ```
//!
//! Without --hard nothing is lost: it moves to the project's `.archive/`
//! folder (projects to `projects/.archive/`), which search and `ls` do not
//! look at, and `pg mv` brings it back.

use super::Context;
use super::target::{Target, resolve};
use crate::index::{Index, update_note};
use crate::note::rule_line;
use crate::output::{date, now};
use crate::project::{Project, files};
use crate::state::State;
use crate::state::journal::Did;
use crate::state::links::Links;
use anyhow::{Context as _, Result};
use std::path::Path;

#[derive(clap::Args)]
pub struct Args {
    /// Remove a local User note ID (not put in a project archive)
    #[arg(long, conflicts_with = "hard")]
    pub(super) user: bool,
    /// A note (id or path), a rule id, a folder/ or a project
    target: String,

    /// Delete for good instead of moving to .archive/
    #[arg(long)]
    hard: bool,
}

pub const ARCHIVE: &str = ".archive";

impl Args {
    pub(super) fn run_user(self, home: &crate::project::Home) -> Result<()> {
        super::personal::scoped_remove(home, self.target)
    }
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    match resolve(cx, &a.target)? {
        Target::Rule { project, rel, id } => {
            let mut removed: Vec<String> = Vec::new();
            update_note(&project, &rel, |n, _, _| {
                let mut kept = Vec::new();
                for l in n.body.lines() {
                    match rule_line(l) {
                        Some((rid, text)) if rid == id => removed.push(text.to_string()),
                        _ => kept.push(l),
                    }
                }
                n.body = kept.join("\n");
                crate::record::asked::tidy(n);
                Ok(())
            })?;
            if !a.hard {
                // the archive is not indexed: a plain file, written under the lock
                let _lock = files::WriteLock::take(&project.meta_dir())?;
                let file = project.dir.join(ARCHIVE).join(&rel);
                let old = if file.exists() { files::read_text(&file)? } else { "# Removed rules\n".to_string() };
                let lines: Vec<String> =
                    removed.iter().map(|text| format!("- {id}: {text} (removed {})", date(now()))).collect();
                let line = lines.join("\n");
                files::write_atomic(&file, format!("{}\n{line}\n", old.trim_end()).as_bytes())?;
            }
            State::open(&project)?.record(Did::Rm { what: id.to_string() })?;
            println!("ok removed {id}{}", if a.hard { "" } else { " (kept in .archive/rules)" });
        }
        Target::Note { project, rel } => {
            let what = rel.trim_end_matches(".md").to_string();
            let kept = take_out(&project, &rel, a.hard)?;
            State::open(&project)?.record(Did::Rm { what: rel.to_string() })?;
            println!("ok removed {}/{what}{}", project.name, kept_note(&project, &what, kept));
        }
        Target::Folder { project, rel } => {
            let kept = take_out(&project, &rel, a.hard)?;
            State::open(&project)?.record(Did::Rm { what: format!("{rel}/") })?;
            println!("ok removed {}/{rel}/{}", project.name, kept_note(&project, &rel, kept));
        }
        Target::Project(project) => {
            let dir = cx.home.projects_dir();
            crate::project::publish::withdraw(&project, &cx.code_dirs(&project));
            if a.hard {
                std::fs::remove_dir_all(&project.dir).context("delete the project")?;
                println!("ok deleted project {}", project.name);
            } else {
                let to = free(&dir.join(ARCHIVE), &project.name);
                std::fs::create_dir_all(dir.join(ARCHIVE))?;
                rename(&project.dir, &to)?;
                println!(
                    "ok removed project {} (kept in projects/{ARCHIVE}/{})",
                    project.name,
                    to.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()
                );
            }
            Links::forget_project(&cx.home, &project.name)?;
        }
    }
    Ok(())
}

/// Moves a note or folder to the project's archive (or deletes it), under
/// the write lock, and drops it from the index.
pub(crate) fn take_out(project: &Project, rel: &str, hard: bool) -> Result<Option<String>> {
    take_out_checked(project, rel, hard, None)
}

fn take_out_checked(
    project: &Project,
    rel: &str,
    hard: bool,
    expected: Option<&files::NoteStamp>,
) -> Result<Option<String>> {
    let _lock = files::WriteLock::take(&project.meta_dir())?;
    let from = project.dir.join(rel);
    let mut archived = None;
    if hard {
        if from.is_dir() { std::fs::remove_dir_all(&from)? } else { std::fs::remove_file(&from)? }
    } else {
        let to = project.dir.join(ARCHIVE).join(rel);
        let to = if to.exists() { free(to.parent().unwrap_or(&project.dir), &name_of(&to)) } else { to };
        std::fs::create_dir_all(to.parent().unwrap_or(&project.dir))?;
        if let Some(expected) = expected {
            expected.verify(&from)?;
        }
        rename(&from, &to)?;
        archived = Some(project.rel(&to));
    }
    prune_empty(&project.dir, rel);
    drop(_lock);
    if expected.is_none() {
        Index::open(project)?; // brings the index up to date for an explicit rm
    }
    // The automatic path's parent action needs the actual archive path
    // even if refreshing derived search state would fail after rename.
    // Index::open resynchronizes the next time the index is used.
    Ok(archived)
}

/// The folders a note or folder leaves empty behind it, taken out (up to
/// the project's own folder; a folder with anything left in it stays).
pub(crate) fn prune_empty(project_dir: &std::path::Path, rel: &str) {
    let mut dir = project_dir.join(rel.trim_end_matches('/'));
    while let Some(parent) = dir.parent() {
        if parent == project_dir || !parent.starts_with(project_dir) {
            break;
        }
        // remove_dir fails on a folder that is not empty: what we want
        if std::fs::remove_dir(parent).is_err() {
            break;
        }
        dir = parent.to_path_buf();
    }
}

/// Where what was taken out is, as the archive named it, and how it comes back.
fn kept_note(project: &Project, rel: &str, archived: Option<String>) -> String {
    let Some(at) = archived else { return String::new() };
    let word = |p: String| if p.contains(char::is_whitespace) { format!("\"{p}\"") } else { p };
    let from = word(format!("{}/{}", project.name, at.trim_end_matches(".md").trim_end_matches('/')));
    format!(" (kept in .archive: pg mv {from} {} brings it back)", word(rel.trim_end_matches('/').to_string()))
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `dir/name`, or `dir/name-2` ... when taken (before the extension).
fn free(dir: &Path, name: &str) -> std::path::PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    let mut p = dir.join(name);
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem}-{n}{ext}"));
        n += 1;
    }
    p
}

/// A rename that tolerates Windows holding the file for an instant.
pub fn rename(from: &Path, to: &Path) -> Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(_) if tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(e).with_context(|| format!("move {} to {}", from.display(), to.display())),
        }
    }
}
