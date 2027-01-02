//! What agents are told. The core goes into each agent's instructions file
//! through `pg setup` and is read in every conversation: it is short and
//! says when to use pg. How to use a command well is in its own help.

use crate::project::{Home, files};
use anyhow::Result;

pub const CORE: &str = include_str!("core.md");
/// The same for an app that reaches pg over MCP: in its tools' words, and
/// only what they can do.
pub const MCP: &str = include_str!("mcp.md");

const START: &str = "<!-- paragma:start -->";
const END: &str = "<!-- paragma:end -->";

/// The section written into an agent's instructions file.
pub fn section() -> String {
    format!("{START}\n## Memory (Paragma)\n\n{CORE}{END}\n")
}

/// The lines earlier versions of pg wrote in their section: a line inside
/// the section that is neither one of these nor one of this version's is
/// the user's own.
const EARLIER: &str = include_str!("earlier.md");
const HEADING: &str = "## Memory (Paragma)";

/// What writing the section did to a file.
#[derive(Debug, PartialEq)]
pub enum Written {
    /// It was there as this version writes it.
    Unchanged,
    /// Written; the user's own lines found inside the old section (this
    /// many) were kept, just below it.
    Written { kept: usize },
}

/// Writes (or replaces) Paragma's section in an instructions file, keeping
/// the rest of it: only pg's own lines are replaced, never the user's.
pub fn install(path: &std::path::Path) -> Result<Written> {
    let old = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let Some((text, kept)) = with_section(&old) else { return Ok(Written::Unchanged) };
    files::write_settings(path, text.as_bytes())?;
    Ok(Written::Written { kept })
}

/// The text with this version's section in it, and how many of the user's
/// lines were found inside the old one; None when it is there already.
fn with_section(old: &str) -> Option<(String, usize)> {
    let section = section();
    let Some((i, end)) = place(old) else {
        // what is there stays as it is, a blank line between
        let gap = if old.ends_with('\n') { "\n" } else { "\n\n" };
        let text = if old.trim().is_empty() { section } else { format!("{old}{gap}{section}") };
        return Some((text, 0));
    };
    if old[i..end] == section {
        return None;
    }
    // what the user wrote inside the section goes just below it, as written
    let theirs: Vec<&str> = old[i..end].lines().filter(|l| !l.trim().is_empty() && !ours(l)).collect();
    let mut text = format!("{}{section}", &old[..i]);
    if !theirs.is_empty() {
        text.push('\n');
        for l in &theirs {
            text.push_str(l);
            text.push('\n');
        }
    }
    // a blank line before what follows, as Markdown wants
    if !old[end..].is_empty() && !old[end..].starts_with(['\n', '\r']) {
        text.push('\n');
    }
    text.push_str(&old[end..]);
    (text != old).then_some((text, theirs.len()))
}

/// Where Paragma's section is: between its marks, or, written without
/// them (by hand, or the marks lost), from its heading to the next heading.
/// The end includes the line break after it.
fn place(text: &str) -> Option<(usize, usize)> {
    let line_end = |at: usize| text[at..].find('\n').map_or(text.len(), |n| at + n + 1);
    if let (Some(i), Some(j)) = (text.find(START), text.find(END))
        && j > i
    {
        return Some((i, line_end(j)));
    }
    let mut offset = 0;
    let mut start = None;
    for line in text.split_inclusive('\n') {
        let t = line.trim_end();
        match start {
            None if t == HEADING => start = Some(offset),
            Some(s) if t.starts_with("# ") || t.starts_with("## ") => return Some((s, offset)),
            _ => {}
        }
        offset += line.len();
    }
    start.map(|s| (s, text.len()))
}

/// A line pg writes in its section, this version or an earlier one.
pub fn ours(line: &str) -> bool {
    let t = line.trim();
    [START, END, HEADING].contains(&t) || CORE.lines().chain(EARLIER.lines()).any(|l| l.trim() == t)
}

/// Whether an instructions file has Paragma's section (any version).
pub fn installed(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|t| place(&t).is_some())
}

/// Whether the section is there as this version writes it.
pub fn up_to_date(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|t| place(&t).is_some() && with_section(&t).is_none())
}

/// Takes the section out; what the user wrote, inside it too, stays. A file
/// with nothing else in it goes.
pub fn uninstall(path: &std::path::Path) -> Result<()> {
    let old = std::fs::read_to_string(path)?;
    let text = without_section(&old);
    if text.trim().is_empty() {
        crate::safe::remove(path)?;
    } else if text != old {
        files::write_settings(path, text.as_bytes())?;
    }
    Ok(())
}

fn without_section(old: &str) -> String {
    let Some((i, end)) = place(old) else { return old.to_string() };
    let theirs: String =
        old[i..end].lines().filter(|l| !l.trim().is_empty() && !ours(l)).map(|l| format!("{l}\n")).collect();
    let (before, after) = (&old[..i], &old[end..]);
    // the blank line pg put before its section goes with it
    let before = match before.strip_suffix('\n') {
        Some(b) if b.ends_with('\n') => b,
        _ => before,
    };
    let after = if before.is_empty() && theirs.is_empty() { after.trim_start_matches(['\n', '\r']) } else { after };
    let gap = |a: &str, b: &str| {
        if a.is_empty() || b.is_empty() || a.ends_with("\n\n") || b.starts_with(['\n', '\r']) { "" } else { "\n" }
    };
    let head = format!("{before}{}{theirs}", gap(before, &theirs));
    let between = gap(&head, after);
    format!("{head}{between}{after}")
}

/// pg before 1.1 kept copies of its general skills in
/// `<home>/skills/paragma-<name>/`: taken out, with nothing else there.
pub fn remove_general(home: &Home) {
    let dir = home.root.join("skills");
    for name in ["coding", "projects", "knowledge", "maintenance", "repair"] {
        let old = dir.join(format!("paragma-{name}"));
        let file = old.join("SKILL.md");
        if std::fs::read_to_string(&file).is_ok_and(|t| t.starts_with(&format!("---\nname: paragma-{name}\n"))) {
            let _ = crate::safe::remove(&file);
            crate::safe::remove_empty_dir(&old);
        }
    }
    crate::safe::remove_empty_dir(&dir);
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/skills/mod.rs"]
mod tests;
