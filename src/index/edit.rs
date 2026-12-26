//! Changing a note file and its index entry together.

use super::Index;
use crate::note::{Kind, Note, Value};
use crate::project::{Project, files};
use anyhow::{Context, Result, bail};

/// Changes a note under the project's write lock and indexes it at once,
/// so the next command (or a parallel one) sees it. `change` gets the note
/// (empty when the file does not exist yet) and whether it existed; a new
/// note gets the next id of its kind.
pub fn update_note<T>(
    project: &Project,
    rel: &str,
    change: impl FnOnce(&mut Note, bool, &Index) -> Result<T>,
) -> Result<(String, T)> {
    update(project, rel, Before::Unchecked, change).map(|(id, result, _)| (id, result))
}

/// Updates only if the full on-disk text still matches the caller's
/// expectation. `None` expects no file. Returns the very text written
/// under the lock, including any assigned id and final newline; a later
/// write can't become the caller's saved base by mistake.
pub fn update_note_checked<T>(
    project: &Project,
    rel: &str,
    expected: Option<&str>,
    change: impl FnOnce(&mut Note, bool, &Index) -> Result<T>,
) -> Result<(String, T, String)> {
    update(project, rel, Before::Expected(expected), change)
}

enum Before<'a> {
    Unchecked,
    Expected(Option<&'a str>),
}

fn update<T>(
    project: &Project,
    rel: &str,
    before: Before<'_>,
    change: impl FnOnce(&mut Note, bool, &Index) -> Result<T>,
) -> Result<(String, T, String)> {
    let _lock = files::WriteLock::take(&project.meta_dir())?;
    let mut index = Index::open(project)?;
    update_locked(project, &mut index, rel, before, change)
}

pub(crate) enum NoteGuard {
    /// The caller validates any selected line in the parsed note.
    Any,
    /// The path must still be empty when read, including no dangling link.
    Missing,
    /// This is the on-disk text on which the selection was based.
    Text(String),
}

/// Choose the note from the refreshed index and edit it while holding the
/// same project lock. The selector's evidence belongs to this write only.
pub(crate) fn update_note_selected<T, R>(
    project: &Project,
    select: impl FnOnce(&Index) -> Result<(String, NoteGuard, T)>,
    change: impl FnOnce(&mut Note, bool, &Index, T) -> Result<R>,
) -> Result<(String, String, R, String)> {
    let _lock = files::WriteLock::take(&project.meta_dir())?;
    let mut index = Index::open(project)?;
    let (rel, guard, selected) = select(&index)?;
    let before = match &guard {
        NoteGuard::Any => Before::Unchecked,
        NoteGuard::Missing => {
            if project.note_file(&rel).symlink_metadata().is_ok() {
                bail!("another note took the chosen path; try again");
            }
            Before::Expected(None)
        }
        NoteGuard::Text(expected) => Before::Expected(Some(expected)),
    };
    let (id, result, saved) =
        update_locked(project, &mut index, &rel, before, |n, exists, index| change(n, exists, index, selected))?;
    Ok((rel, id, result, saved))
}

fn update_locked<T>(
    project: &Project,
    index: &mut Index,
    rel: &str,
    before: Before<'_>,
    change: impl FnOnce(&mut Note, bool, &Index) -> Result<T>,
) -> Result<(String, T, String)> {
    let file = project.note_file(rel);
    let rel = project.rel(&file);
    // whoever asks (a command, the screen, MCP), nothing leads out
    crate::safe::Inside::new(project, &rel)?;
    // what a writer killed here before left behind
    if let Some(dir) = file.parent() {
        files::clear_leftovers(dir);
    }
    let old = match files::read_text(&file) {
        // (read with a mark in place of what is no UTF-8: writing that back
        // would lose the bytes)
        Ok(text)
            if text.contains('\u{fffd}') && std::fs::read(&file).is_ok_and(|b| std::str::from_utf8(&b).is_err()) =>
        {
            bail!("{rel} is not UTF-8 text; save it as UTF-8 first, nothing was changed");
        }
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("read {}", file.display())),
    };
    if let Before::Expected(expected) = before
        && old.as_deref() != expected
    {
        bail!("the note changed while waiting to save; save again to review it");
    }
    let mut note = old.as_deref().map(Note::parse).unwrap_or_default();
    let result = change(&mut note, old.is_some(), index)?;
    let id = match note.id() {
        Some(id) => id.to_string(),
        None if note.kind() == Kind::Rule => String::new(), // a rules note: its rules have the ids
        None => {
            let id = index.next_id(note.kind())?;
            // first, the other keys as they were written
            note.props.set_first("id", Value::Text(id.clone()));
            id
        }
    };
    if !note.body.is_empty() && !note.body.ends_with('\n') {
        note.body.push('\n');
    }
    let saved = note.render();
    files::write_atomic(&file, saved.as_bytes())?;
    index.refresh(project, &rel)?;
    Ok((id, result, saved))
}
