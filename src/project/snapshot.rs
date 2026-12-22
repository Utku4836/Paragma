//! A project note read whole and as it is on disk: an ordinary file inside
//! the project's folder (no link leads out of it), of a bounded size, not
//! changed while it was read. For what shows one note as evidence of
//! another project's or of a decision.

use super::{Project, personal::ProjectBoundary};
use crate::index::Index;
use anyhow::{Context, Result, ensure};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::SystemTime;

const MAX_NOTE_BYTES: u64 = 128 * 1024;
/// pg's own files and instructions for agents: never shown as a note.
const CONTROL: &[&str] = &[
    "project.md",
    "rules.md",
    "rules-replaced.md",
    "core.md",
    "next.md",
    "skill.md",
    "agents.md",
    "claude.md",
    "gemini.md",
    "copilot-instructions.md",
    "instructions.md",
    "preferences.md",
    "user.md",
];

/// The path of an ordinary note: not an instruction or a control file, not
/// a skill, not the archive.
pub(crate) fn ordinary_path(path: &str) -> Result<()> {
    let key = path_key(path)?;
    for part in key.split('/') {
        ensure!(
            !matches!(part, "skills" | "transcripts" | "instructions" | "hooks" | "user")
                && !part.ends_with("-skills")
                && !part.ends_with("-archive"),
            "this folder does not hold ordinary notes"
        );
    }
    let file = key.rsplit('/').next().unwrap_or_default();
    ensure!(!CONTROL.contains(&file), "control and instruction files are not ordinary notes");
    Ok(())
}

/// The note's text; None when it is not there.
pub(crate) fn text(project: &Project, path: &str, index: &Index) -> Result<Option<String>> {
    ensure!(!index.is_markdown_attachment(path)?, "a file kept with a note is not an ordinary note");
    let Some(p) = inside(project, path)? else { return Ok(None) };
    let pre = match p.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(ordinary(&pre) && pre.len() <= MAX_NOTE_BYTES, "the note is not an ordinary file of a bounded size");
    ensure!(
        !ProjectBoundary::for_project(&project.dir).is_some_and(|b| b.excludes_with_metadata(&p, &pre)),
        "the note is outside the project's memory"
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(&p)?;
    let before = file.metadata()?;
    ensure!(
        ordinary(&before) && same_file(&before, &pre) && stamp(&before)? == stamp(&pre)?,
        "the note changed before it was opened"
    );
    let mut text = String::new();
    (&file).take(MAX_NOTE_BYTES + 1).read_to_string(&mut text)?;
    let after = file.metadata()?;
    let live = p.symlink_metadata()?;
    ensure!(
        ordinary(&live)
            && same_file(&after, &live)
            && stamp(&before)? == stamp(&after)?
            && stamp(&after)? == stamp(&live)?
            && text.len() as u64 == after.len(),
        "the note is incomplete or changed while it was read"
    );
    Ok(Some(text))
}

fn inside(project: &Project, path: &str) -> Result<Option<PathBuf>> {
    path_key(path)?;
    let root = project.dir.symlink_metadata()?;
    ensure!(root.is_dir() && not_link(&root), "project memory must be a real directory");
    let mut dir = project.dir.clone();
    let mut names = path.split('/').peekable();
    while let Some(name) = names.next() {
        dir.push(name);
        if names.peek().is_none() {
            return Ok(Some(dir));
        }
        match dir.symlink_metadata() {
            Ok(m) => ensure!(m.is_dir() && not_link(&m), "a project's folders cannot be links"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

fn stamp(m: &fs::Metadata) -> Result<(u64, u128)> {
    Ok((m.len(), m.modified()?.duration_since(SystemTime::UNIX_EPOCH)?.as_nanos()))
}

fn not_link(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !m.is_symlink()
}

fn ordinary(m: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.nlink() != 1 {
            return false;
        }
    }
    m.is_file() && not_link(m)
}

fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (a.dev(), a.ino()) == (b.dev(), b.ino())
    }
    #[cfg(not(unix))]
    {
        a.created().ok() == b.created().ok()
    }
}

fn path_key(path: &str) -> Result<String> {
    ensure!((1..=384).contains(&path.len()) && path.ends_with(".md"), "a scoped Markdown note path is required");
    let mut components = 0;
    for s in path.strip_suffix(".md").unwrap_or_default().split('/') {
        components += 1;
        crate::project::check_name(s)?;
        ensure!(
            s.len() <= 96
                && !s.ends_with('.')
                && !s.contains('%')
                && !s.contains('\u{202e}')
                && !s.contains('\u{202d}')
                && !windows_device(s.split('.').next().unwrap_or_default()),
            "invalid portable note path"
        );
    }
    ensure!(components <= 9, "note path is too deep");
    let folded = crate::project::personal::fold(path);
    if folded != path {
        ensure!(folded.split('/').count() == components, "ambiguous portable note path");
        for s in folded.strip_suffix(".md").context("normalized file extension is invalid")?.split('/') {
            crate::project::check_name(s)?;
            ensure!(
                !s.ends_with('.') && !s.contains('%') && !windows_device(s.split('.').next().unwrap_or_default()),
                "ambiguous portable note path"
            );
        }
    }
    Ok(folded)
}

fn windows_device(name: &str) -> bool {
    let upper = name.trim_end().to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].into_iter().any(|prefix| {
            upper
                .strip_prefix(prefix)
                .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
        })
}
