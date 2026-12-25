//! Files kept with a note (`pg write <note> --file <path>`): a copy next to
//! the note, and a card for it in the note's own "Attachments" section,
//! which pg keeps (the rest of the note is the writer's):
//!
//! ```text
//! ## Attachments
//! - [budget.xlsx](budget.xlsx) · 34 KB · 2026-11-21 · from C:\Users\me\Downloads\budget.xlsx · hash 1a2b3c4d5e6f7a8b
//!   - v1: [budget.v1.xlsx](budget.v1.xlsx) · 30 KB · 2026-11-02 · hash 0f1e2d3c4b5a6978
//! ```
//!
//! The same file again keeps no second copy; a changed one is a new
//! version, the old one kept beside it. A file that holds a key or a
//! password is not kept: memory may go to GitHub.

use super::Project;
use crate::index::update_note;
use crate::note::Note;
use crate::output::{date, now};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The section of a note pg keeps its cards in.
pub const SECTION: &str = "Attachments";

/// Managed metadata belongs to the card, not the original document. The
/// encoded field is optional so reading an old card never rewrites it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Details {
    pub key: String,
    /// Preserve unknown or malformed extension data without treating it as an old-style card.
    #[serde(skip)]
    pub(super) opaque: Option<String>,
    pub rel: Option<String>,
    pub logical: Option<String>,
    pub history: std::collections::BTreeMap<String, String>,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
}

/// A file kept with a note, as its card says.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub details: Option<Details>,
    /// The file's name beside the note.
    pub name: String,
    pub size: u64,
    pub date: String,
    pub source: String,
    pub hash: String,
    /// Older versions: name, size, date, hash.
    pub versions: Vec<(String, u64, String, String)>,
}

/// FNV-1a over every byte: the same file is known again.
pub fn hash(bytes: &[u8]) -> String {
    format!("{:016x}", hash_next(0xcbf2_9ce4_8422_2325, bytes))
}
fn hash_next(mut h: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A restored original may differ even when its name and length still match.
/// Stream the current edition rather than holding two large files in memory.
fn recorded_bytes(path: &Path, recorded: &str) -> Result<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut buf = [0u8; 32 * 1024];
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h = hash_next(h, &buf[..n]);
    }
    ensure!(
        format!("{h:016x}") == recorded,
        "the kept file changed outside its recorded revision; inspect both copies before replacing it"
    );
    Ok(())
}

/// On filesystems without hard links, a failed read or write must not leave
/// a partial backup under the next version's final name.
fn copy_backup(mut source: impl std::io::Read, backup: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let parent = backup.parent().ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    std::io::copy(&mut source, &mut staged)?;
    staged.as_file().sync_all()?;
    staged.persist_noclobber(backup).map_err(|e| e.error)?;
    Ok(())
}

/// "34 KB", "2.1 MB".
pub fn size(n: u64) -> String {
    match n {
        n if n < 1024 => format!("{n} B"),
        n if n < 1024 * 1024 => format!("{} KB", n.div_ceil(1024)),
        n => format!("{:.1} MB", n as f64 / 1024.0 / 1024.0),
    }
}

fn parse_size(s: &str) -> u64 {
    let (n, unit) = s.trim().split_once(' ').unwrap_or((s, "B"));
    let n: f64 = n.parse().unwrap_or(0.0);
    (match unit {
        "KB" => n * 1024.0,
        "MB" => n * 1024.0 * 1024.0,
        _ => n,
    }) as u64
}

/// "[name](name)" -> name.
fn link_name(part: &str) -> Option<String> {
    let (name, _) = part.trim().strip_prefix('[')?.split_once("](")?;
    Some(name.to_string())
}

/// The cards of a note's Attachments section.
pub fn cards(note: &Note) -> Vec<Card> {
    let Some(section) = note.section(SECTION) else { return Vec::new() };
    let mut out: Vec<Card> = Vec::new();
    for line in section.lines() {
        let nested = line.starts_with("  ");
        let Some(rest) = line.trim_start().strip_prefix("- ") else { continue };
        let parts: Vec<&str> = rest.split(" · ").collect();
        let field = |prefix: &str| parts.iter().find_map(|p| p.strip_prefix(prefix)).unwrap_or("").to_string();
        if nested {
            // "v1: [name](name) · 30 KB · date · hash h"
            let first = parts.first().copied().unwrap_or("");
            let Some(name) = link_name(first.split_once(": ").map(|x| x.1).unwrap_or(first)) else { continue };
            if let Some(card) = out.last_mut() {
                card.versions.push((
                    name,
                    parts.get(1).map(|s| parse_size(s)).unwrap_or(0),
                    parts.get(2).unwrap_or(&"").to_string(),
                    field("hash "),
                ));
            }
            continue;
        }
        let Some(name) = parts.first().and_then(|p| link_name(p)) else { continue };
        let details = parts.iter().find_map(|p| p.strip_prefix("file-v1 ")).map(|raw| {
            (raw.len() <= 96 * 1024)
                .then(|| URL_SAFE_NO_PAD.decode(raw).ok())
                .flatten()
                .and_then(|bytes| serde_json::from_slice::<Details>(&bytes).ok())
                .unwrap_or_else(|| Details { opaque: Some(raw.to_owned()), ..Default::default() })
        });
        out.push(Card {
            details,
            name,
            size: parts.get(1).map(|s| parse_size(s)).unwrap_or(0),
            date: parts.get(2).unwrap_or(&"").to_string(),
            source: field("from "),
            hash: field("hash "),
            versions: Vec::new(),
        });
    }
    out
}

/// Preserve the managed section on an ordinary note edit. Changing card
/// identities, source revisions or grants is never an implicit body edit.
pub(crate) fn write_prose(note: &mut Note, text: &str, append: bool) -> Result<()> {
    let existing = (!cards(note).is_empty()).then(|| note.section(SECTION)).flatten();
    if append && existing.is_some() {
        note.remove_section(SECTION);
    }
    let before = note.body.trim_end();
    let next = if append && !before.is_empty() { format!("{before}\n\n{text}") } else { text.to_owned() };
    let old = std::mem::replace(&mut note.body, next);
    match (existing, note.section(SECTION)) {
        (Some(keep), Some(proposal)) if proposal != keep => {
            note.body = old;
            bail!("file cards are managed separately; use the file commands to modify the attachment list");
        }
        (Some(keep), None) => note.set_section(SECTION, &keep),
        (None, _) if !cards(note).is_empty() => {
            note.body = old;
            bail!("import managed files explicitly rather than copying attachment cards into another note");
        }
        _ => (),
    }
    Ok(())
}

fn href(note_rel: &str, dest: &str) -> String {
    let mut src = note_rel.split('/').collect::<Vec<_>>();
    src.pop();
    let end = dest.split('/').collect::<Vec<_>>();
    let common = src.iter().zip(&end).take_while(|(a, b)| a == b).count();
    std::iter::repeat_n("..", src.len() - common)
        .chain(end[common..].iter().copied())
        .collect::<Vec<_>>()
        .join("/")
        .replace('%', "%25")
        .replace(' ', "%20")
}
pub(super) fn render(cards: &[Card], note_rel: &str) -> String {
    let mut lines = Vec::new();
    for c in cards {
        let from = if c.source.is_empty() { String::new() } else { format!(" · from {}", c.source) };
        let details = c
            .details
            .as_ref()
            .and_then(|d| {
                d.opaque.clone().or_else(|| serde_json::to_vec(d).ok().map(|bytes| URL_SAFE_NO_PAD.encode(bytes)))
            })
            .map(|encoded| format!(" · file-v1 {encoded}"))
            .unwrap_or_default();
        let link = c
            .details
            .as_ref()
            .and_then(|d| d.rel.as_ref())
            .map(|p| href(note_rel, p))
            .unwrap_or_else(|| c.name.clone());
        lines.push(format!(
            "- [{n}]({link}) · {} · {}{from} · hash {}{details}",
            size(c.size),
            c.date,
            c.hash,
            n = c.name
        ));
        for (i, (name, sz, d, h)) in c.versions.iter().enumerate() {
            let link = c
                .details
                .as_ref()
                .and_then(|d| d.history.get(h))
                .map(|p| href(note_rel, p))
                .unwrap_or_else(|| name.clone());
            lines.push(format!("  - v{}: [{name}]({link}) · {} · {d} · hash {h}", i + 1, size(*sz)));
        }
    }
    lines.join("\n")
}

/// The text a file holds, to look for keys in it: a document's text, a
/// text file's text, nothing for other files.
fn text_of(path: &Path, bytes: &[u8]) -> String {
    if crate::docs::Kind::of(path).is_some() {
        return crate::docs::text(path).unwrap_or_default();
    }
    match std::str::from_utf8(bytes) {
        Ok(t) if !t.contains('\0') => t.to_string(),
        _ => String::new(),
    }
}

/// What was done.
pub enum Kept {
    New { name: String, size: u64 },
    Version { name: String, size: u64, old: String },
    Same { name: String },
}

/// Keeps a copy of `source` next to the note `rel` (made when not there).
pub fn keep(project: &Project, rel: &str, source: &Path) -> Result<Kept> {
    if super::personal::ProjectBoundary::for_project(&project.dir).is_some_and(|scope| scope.excludes(source)) {
        bail!("User memory is local; use the explicit --user scope");
    }
    if let Some(scope) = super::personal::ProjectBoundary::for_project(&project.dir) {
        let actual = source.canonicalize()?;
        ensure!(
            !scope.data_path(&actual) || actual.starts_with(project.dir.canonicalize()?),
            "explicitly export from the other project before importing this file"
        );
    }
    let meta = std::fs::symlink_metadata(source)?;
    ensure!(meta.is_file(), "choose a regular file, not a link or device");
    let bytes = std::fs::read(source).map_err(|e| anyhow::anyhow!("cannot read {}: {e}", source.display()))?;
    // a key or a password in it: not kept (memory may go to GitHub)
    let (_, found) = crate::record::secrets::mask(&text_of(source, &bytes));
    if !found.is_empty() {
        bail!(
            "{} holds what looks like a secret ({}): not kept, memory may go to GitHub. Keep the key with pg write --secret \"<title>\" <value>, or a copy of the file without it",
            source.display(),
            found.join(", ")
        );
    }
    let h = hash(&bytes);
    let rel = if rel.ends_with(".md") { rel.to_string() } else { format!("{rel}.md") };
    let folder = Path::new(&rel).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let dir = project.dir.join(&folder);
    // Attachment cards may name a note's own folder, never another
    // project, a private namespace, or a linked external location.
    super::assets::owner_directory(project, &rel)?;
    std::fs::create_dir_all(&dir)?;
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    super::assets::safe_leaf(&name)?;
    let from = std::path::absolute(source).unwrap_or_else(|_| source.to_path_buf()).display().to_string();
    let today = date(now());
    let title = Path::new(&rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let (_, kept) = update_note(project, &rel, |n, exists, index| {
        if !exists {
            n.props.set_text("type", crate::note::Kind::Note.as_str());
            n.props.set_text("title", title.clone());
        }
        let mut all = cards(n);
        let mut named = all.iter_mut().filter(|c| c.name == name);
        let existing = named.next();
        ensure!(
            named.next().is_none(),
            "several files on this note have that name; inspect their references or use a distinct name"
        );
        let kept = match existing {
            Some(c) => {
                let owner = n.id().context("file owner has no stable identity; inspect its note")?;
                let asset = super::assets::from_card(owner, &rel, c).context("cannot read the existing file card")?;
                let current = super::assets::checked_relative(&project.dir, &asset.rel)
                    .context("the recorded original is unavailable; inspect the note and the saved file")?;
                if c.hash == h {
                    ensure!(std::fs::read(current)? == bytes, "kept file differs from this input; nothing overwritten");
                    Kept::Same { name: name.clone() }
                } else {
                    let conflict: bool = index.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1 AND path!=?2)",
                        (owner, &rel),
                        |r| r.get(0),
                    )?;
                    ensure!(!conflict, "file owner is ambiguous; resolve conflicting owner notes before replacing it");
                    recorded_bytes(&current, &c.hash)?;
                    let (old, old_rel) = if asset.rel.starts_with(".pg-files/") {
                        // Do not materialize a previously private, immutable original in a visible folder.
                        ensure!(
                            bytes.len() <= 24 * 1024 * 1024 && c.versions.len() < 24,
                            "file or history exceeds the managed revision limit; keep a separate output"
                        );
                        let d = c.details.as_mut().context("managed file identity is missing")?;
                        let (next, _) = super::assets::payload(project, &d.key, &name, &bytes)?;
                        d.rel = Some(next);
                        (name.clone(), asset.rel.clone())
                    } else {
                        // A moved owner can live in a different folder to its original.
                        // Keep the legacy on-disk layout and pin the actual old path on the card.
                        let k = c.versions.len() + 1;
                        let leaf = current.file_name().and_then(|v| v.to_str()).context("invalid recorded filename")?;
                        let old = match leaf.rsplit_once('.') {
                            Some((stem, ext)) => format!("{stem}.v{k}.{ext}"),
                            None => format!("{leaf}.v{k}"),
                        };
                        let backup = current.with_file_name(&old);
                        ensure!(
                            backup.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                            "version destination already exists; not overwriting it"
                        );
                        std::fs::hard_link(&current, &backup)
                            .or_else(|_| copy_backup(std::fs::File::open(&current)?, &backup))?;
                        super::files::write_atomic(&current, &bytes)?;
                        c.source = from.clone();
                        let old_rel = Path::new(&asset.rel).with_file_name(&old).to_string_lossy().replace('\\', "/");
                        (old, old_rel)
                    };
                    if let Some(d) = &mut c.details
                        && d.rel.is_some()
                    {
                        d.history.insert(c.hash.clone(), old_rel);
                    }
                    let old_label = if asset.rel.starts_with(".pg-files/") {
                        format!("the pinned revision @{}", c.hash)
                    } else {
                        old.clone()
                    };
                    c.versions.push((old, c.size, c.date.clone(), c.hash.clone()));
                    c.size = bytes.len() as u64;
                    c.date = today.clone();
                    c.hash = h.clone();
                    Kept::Version { name: name.clone(), size: bytes.len() as u64, old: old_label }
                }
            }
            None => {
                // a file of that name beside the note, not one pg kept: another name
                let mut file = name.clone();
                let mut k = 2;
                while dir.join(&file).symlink_metadata().is_ok() || all.iter().any(|c| c.name == file) {
                    file = match name.rsplit_once('.') {
                        Some((stem, ext)) => format!("{stem}-{k}.{ext}"),
                        None => format!("{name}-{k}"),
                    };
                    k += 1;
                }
                let key = super::assets::new_key()?;
                let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
                std::io::Write::write_all(&mut temp, &bytes)?;
                temp.as_file().sync_all()?;
                temp.persist_noclobber(dir.join(&file)).map_err(|e| e.error)?;
                all.push(Card {
                    details: Some(Details { key, ..Details::default() }),
                    name: file.clone(),
                    size: bytes.len() as u64,
                    date: today.clone(),
                    source: from.clone(),
                    hash: h.clone(),
                    versions: Vec::new(),
                });
                Kept::New { name: file, size: bytes.len() as u64 }
            }
        };
        n.set_section(SECTION, &render(&all, &rel));
        Ok(kept)
    })?;
    Ok(kept)
}

/// Every file kept with a note in the projects folder: its path under it
/// (project/folder/name, versions too) and size.
pub fn all(projects: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for (rel, text) in super::scan::all_notes(projects) {
        let note = Note::parse(&text);

        let owner = note.id().unwrap_or("legacy");
        for c in cards(&note) {
            // Explicitly moved managed files live at project-relative paths.
            if let Some((project, note)) = rel.split_once('/')
                && let Some(asset) = super::assets::from_card(owner, note, &c)
                && let Ok(p) = super::assets::checked_relative(&projects.join(project), &asset.rel)
                && let Ok(m) = p.metadata()
            {
                out.push((format!("{project}/{}", asset.rel), m.len()));
            }
            for (v, _, _, hash) in &c.versions {
                if let Some((project, note_rel)) = rel.split_once('/') {
                    let rel = c.details.as_ref().and_then(|d| d.history.get(hash).cloned()).unwrap_or_else(|| {
                        Path::new(note_rel)
                            .parent()
                            .unwrap_or(Path::new(""))
                            .join(v)
                            .to_string_lossy()
                            .replace('\\', "/")
                    });
                    if let Ok(file) = super::assets::checked_relative(&projects.join(project), &rel)
                        && let Ok(m) = file.metadata()
                    {
                        out.push((format!("{project}/{rel}"), m.len()));
                    }
                }
            }
        }
    }
    out
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/project/attach.rs"]
mod tests;

#[cfg(test)]
mod copy_backup_tests {
    use super::copy_backup;
    use std::io::{Error, Read};

    #[test]
    fn the_copy_fallback_never_publishes_a_partial_or_overwrites_an_existing_version() {
        struct Fails;
        impl Read for Fails {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(Error::other("simulated device read failure"))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("report.v1.txt");
        assert!(copy_backup(b"partial".as_slice().chain(Fails), &target).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        copy_backup(b"complete".as_slice(), &target).unwrap();
        assert!(copy_backup(b"another file".as_slice(), &target).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"complete");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
