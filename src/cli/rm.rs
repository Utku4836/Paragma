//! pg rm: take a note, a rule, a folder or a project out of memory.
//!
//! ```text
//! pg rm e45                 a note, by id or path
//! pg rm r3                  one rule (its line leaves rules.md)
//! pg rm physics/            a folder
//! pg rm old-project         a project
//! pg rm e45 --hard          not kept in .archive/
//! ```
//!
//! Without --hard it moves to the project's `.archive/` folder (projects to
//! `projects/.archive/`), which search and `ls` do not look at, and `pg mv`
//! brings it back. With or without, the trash keeps it for `pg undo`. A whole
//! project is removed only by the user, in their own terminal.

use super::Context;
use super::target::{Target, resolve};
use crate::index::{Index, update_note};
use crate::note::rule_line;
use crate::output::{date, now};
use crate::project::{Project, files};
use crate::safe;
use crate::state::State;
use crate::state::journal::Did;
use crate::state::links::Links;
use anyhow::Result;
use std::path::Path;

#[derive(clap::Args)]
pub struct Args {
    /// Remove a local User note ID (not put in a project archive)
    #[arg(long, conflicts_with = "hard")]
    pub(super) user: bool,
    /// A note (id or path), a rule id, a folder/ or a project
    target: String,

    /// Do not keep it in .archive/ (pg undo still brings it back, as long as the trash keeps it)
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
    let hard = if a.hard { " (pg undo brings it back)" } else { "" };
    match resolve(cx, &a.target, "rm")? {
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
            println!("ok removed {id}{}", if a.hard { hard } else { " (kept in .archive/rules)" });
        }
        Target::Note { project, rel } => {
            let what = rel.trim_end_matches(".md").to_string();
            let kept = take_out(&project, &rel, a.hard)?;
            State::open(&project)?.record(Did::Rm { what: rel.to_string() })?;
            println!("ok removed {}/{what}{}{hard}", project.name, kept_note(&project, &what, kept));
        }
        Target::Folder { project, rel } => {
            let kept = take_out(&project, &rel, a.hard)?;
            State::open(&project)?.record(Did::Rm { what: format!("{rel}/") })?;
            println!("ok removed {}/{rel}/{}{hard}", project.name, kept_note(&project, &rel, kept));
        }
        Target::Project(project) => remove_project(cx, &project, a.hard)?,
    }
    Ok(())
}

/// Takes a whole project out of memory: the owner's own act, at their
/// terminal. No code folder is touched.
fn remove_project(cx: &Context, project: &Project, hard: bool) -> Result<()> {
    let name = &project.name;
    super::owner_only(&format!(
        "pg rm {name}{} removes the whole project from Paragma's memory (never a code folder)",
        if hard { " --hard" } else { "" }
    ))?;
    let dir = cx.home.projects_dir();
    crate::project::publish::withdraw(project, &cx.code_dirs(project));
    let keys = !crate::project::env::load(project).is_empty();
    if hard {
        safe::remove_tree(&project.dir)?;
        println!("ok removed project {name} from Paragma's memory, no code folder touched (pg undo brings it back)");
        if keys {
            println!(
                "its keys are not kept in the trash: they stay in projects/{ARCHIVE}/{name}/ until you delete them"
            );
        }
    } else {
        let to = free(&dir.join(ARCHIVE), name);
        safe::create_dir(&dir.join(ARCHIVE))?;
        safe::rename(&project.dir, &to)?;
        println!(
            "ok removed project {name} (kept in projects/{ARCHIVE}/{}): pg undo brings it back; no code folder touched",
            to.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()
        );
    }
    Links::forget_project(&cx.home, name)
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
        if from.is_dir() { safe::remove_tree(&from)? } else { safe::remove(&from)? }
    } else {
        let to = project.dir.join(ARCHIVE).join(rel);
        let to = if to.exists() { free(to.parent().unwrap_or(&project.dir), &name_of(&to)) } else { to };
        safe::create_dir(to.parent().unwrap_or(&project.dir))?;
        if let Some(expected) = expected {
            expected.verify(&from)?;
        }
        safe::rename(&from, &to)?;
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
        // fails on a folder that is not empty: what we want
        if !safe::remove_empty_dir(parent) {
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
