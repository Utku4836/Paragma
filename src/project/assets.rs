//! Project-scoped handles to files already kept on note cards. Reading a
//! legacy card is side-effect free. The note owns the stable reference;
//! selectors and metadata never cause a file to execute or leave the device.
mod excerpts;
mod intake;
mod motion;
pub(crate) use excerpts::{forget, remember};
pub(crate) use intake::{apply_import, import_many, preview_import, revise_text, revise_text_checked};
pub(crate) use motion::move_plan;

use super::{
    Project,
    attach::{self, Card, Details},
    files,
    personal::ProjectBoundary,
};
use crate::{index::Index, note::Note};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Asset {
    pub reference: String,
    pub name: String,
    pub rel: String,
    pub display_rel: String,
    pub owner: String,
    pub revision: String,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
}

pub(super) fn new_key() -> Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("could not allocate a file identity"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn valid_key(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn safe_leaf(s: &str) -> Result<()> {
    super::check_name(s)?;
    let lower = s.to_lowercase();
    ensure!(
        s.len() <= 240
            && !s.contains(['[', ']', '(', ')', '#'])
            && !s.contains(" · ")
            && !s.ends_with('.')
            && !lower.ends_with(".env")
            && !matches!(
                lower.as_str(),
                "core.md" | "agents.md" | "claude.md" | "gemini.md" | "project.md" | "rules.md" | "preferences.md"
            ),
        "choose a portable attachment name, not an instruction or settings file"
    );
    let base = lower.split('.').next().unwrap_or_default();
    ensure!(
        !matches!(base, "con" | "aux" | "nul" | "prn")
            && !(base.len() == 4
                && (base.starts_with("com") || base.starts_with("lpt"))
                && base.as_bytes()[3].is_ascii_digit()),
        "reserved filename"
    );
    Ok(())
}

fn safe_rel(s: &str) -> Result<()> {
    ensure!(!s.is_empty() && s.len() <= 1024 && s.split('/').count() <= 24, "invalid project-relative file path");
    if let Some(rest) = s.strip_prefix(".pg-files/") {
        let parts: Vec<_> = rest.split('/').collect();
        ensure!(
            parts.len() >= 3
                && valid_key(parts[0])
                && parts[1].len() == 16
                && parts[1].bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid managed file location"
        );
        for part in &parts[2..] {
            safe_leaf(part)?;
        }
    } else {
        for component in s.split('/') {
            safe_leaf(component)?;
        }
    }
    Ok(())
}

/// Resolve an existing relative path, excluding link components, hidden
/// settings and private User memory. The same check is used by CLI and UI.
pub(crate) fn checked_relative(root: &Path, rel: &str) -> Result<PathBuf> {
    safe_rel(rel)?;
    let base = root.canonicalize()?;
    let mut at = base.clone();
    for part in rel.split('/') {
        at.push(part);
        let meta = fs::symlink_metadata(&at)?;
        ensure!(!meta.is_symlink(), "file links are not followed");
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(meta.file_attributes() & 0x400 == 0, "file links are not followed");
        }
    }
    let actual = at.canonicalize()?;
    ensure!(actual.starts_with(&base) && fs::metadata(&actual)?.is_file(), "not a regular project file");
    ensure!(
        !ProjectBoundary::for_project(root).is_some_and(|b| b.excludes(&actual)),
        "User records are outside this project"
    );
    Ok(actual)
}

fn valid_owner(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn key_for(owner: &str, c: &Card) -> Option<String> {
    if let Some(d) = &c.details {
        return valid_key(&d.key).then(|| d.key.clone());
    }
    // A legacy card's basename is unique within its note. Freeze this key
    // when metadata is explicitly changed; don't persist anything on read.
    Some(files::digest(format!("paragma:file:v1:{owner}:{}", c.name).as_bytes())[..32].to_string())
}

pub(crate) fn from_card(owner: &str, note_rel: &str, c: &Card) -> Option<Asset> {
    if !valid_owner(owner) || safe_leaf(&c.name).is_err() {
        return None;
    }
    let rel = c.details.as_ref().and_then(|d| d.rel.clone()).unwrap_or_else(|| {
        Path::new(note_rel).parent().unwrap_or(Path::new("")).join(&c.name).to_string_lossy().replace('\\', "/")
    });
    safe_rel(&rel).ok()?;
    let key = key_for(owner, c)?;
    if c.hash.len() != 16 || !c.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let display_rel = c
        .details
        .as_ref()
        .and_then(|d| d.logical.clone())
        .unwrap_or_else(|| if rel.starts_with(".pg-files/") { c.name.clone() } else { rel.clone() });
    safe_rel(&display_rel).ok()?;
    Some(Asset {
        display_rel,
        reference: format!("file:{owner}:{key}"),
        name: c.name.clone(),
        rel,
        owner: owner.into(),
        revision: c.hash.clone(),
        title: c.details.as_ref().map(|d| d.title.clone()).unwrap_or_default(),
        description: c.details.as_ref().map(|d| d.description.clone()).unwrap_or_default(),
        tags: c.details.as_ref().map(|d| d.tags.clone()).unwrap_or_default(),
    })
}

/// Resolve the path to an owner note without accepting a linked ancestor.
pub(super) fn owner_directory(project: &Project, rel: &str) -> Result<()> {
    ensure!(rel.ends_with(".md") && rel.split('/').all(|s| super::check_name(s).is_ok()), "invalid owner note");
    let root = project.dir.canonicalize()?;
    let mut dir = root.clone();
    for part in rel.split('/').take(rel.split('/').count() - 1) {
        dir.push(part);
        match dir.symlink_metadata() {
            Ok(meta) => ensure!(
                meta.is_dir() && !meta.is_symlink() && dir.canonicalize()?.starts_with(&root),
                "owner folder is not a regular project directory"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&dir)?,
            Err(e) => return Err(e.into()),
        }
    }
    if project.dir.join(rel).symlink_metadata().is_ok() {
        checked_relative_owner(&project.dir, rel)?;
    }
    Ok(())
}

fn owner_record(project: &Project, index: &Index, owner: &str) -> Result<(String, Note)> {
    let mut q = index.db.prepare_cached("SELECT path FROM notes WHERE id=?1 LIMIT 2")?;
    let paths = q.query_map([owner], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let [path] = paths.as_slice() else {
        anyhow::bail!("file owner is missing or ambiguous; inspect and resolve any conflicting owner notes first")
    };
    let raw = crate::project::files::regular_note_bytes(&checked_relative_owner(&project.dir, path)?)?
        .context("file owner note is missing")?;
    let note = Note::parse(std::str::from_utf8(&raw)?);
    ensure!(note.id() == Some(owner), "file owner changed; list files again");
    Ok((path.clone(), note))
}

// Unlike payload names, an owner can be a project or rules note; project
// roots and canonical boundaries still apply.
fn checked_relative_owner(root: &Path, rel: &str) -> Result<PathBuf> {
    ensure!(rel.ends_with(".md") && rel.split('/').all(|s| super::check_name(s).is_ok()), "invalid owner note");
    let base = root.canonicalize()?;
    let mut path = base.clone();
    for part in rel.split('/') {
        path.push(part);
        ensure!(!path.symlink_metadata()?.is_symlink(), "links are not followed");
    }
    let file = path.canonicalize()?;
    ensure!(
        file.starts_with(&base) && !ProjectBoundary::for_project(root).is_some_and(|b| b.excludes(&file)),
        "file owner outside project"
    );
    Ok(file)
}

fn split(reference: &str) -> Result<(&str, &str)> {
    let (owner, key) =
        reference.strip_prefix("file:").and_then(|r| r.split_once(':')).context("expected file:<note>:<id>")?;
    ensure!(valid_owner(owner) && valid_key(key), "invalid file reference");
    Ok((owner, key))
}

pub(crate) fn list(project: &Project) -> Result<Vec<Asset>> {
    let index = Index::open(project)?;
    // Only read owners whose indexed bodies mention an Attachments heading.
    // This is a metadata-only operation, never a scan of binary file contents.
    let mut q=index.db.prepare("SELECT DISTINCT n.id, n.path FROM notes n JOIN chunks c ON c.path=n.path WHERE n.id IS NOT NULL AND (c.heading='Attachments' OR instr(c.text,'## Attachments')>0) ORDER BY n.path")?;
    let candidates = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut assets = Vec::new();
    for rec in candidates {
        let (owner, rel) = rec?;
        let Ok(path) = checked_relative_owner(&project.dir, &rel) else { continue };
        let Ok(text) = fs::read_to_string(path) else { continue };
        let note = Note::parse(&text);
        if note.id() == Some(owner.as_str()) {
            assets.extend(attach::cards(&note).iter().filter_map(|c| from_card(&owner, &rel, c)));
        }
    }
    Ok(assets)
}

fn locate(project: &Project, index: &Index, reference: &str) -> Result<(String, Note, Vec<Card>, usize, Asset)> {
    let (owner, _) = split(reference)?;
    let (rel, note) = owner_record(project, index, owner)?;
    locate_card(rel, note, owner, reference)
}
fn locate_card(
    rel: String,
    note: Note,
    owner: &str,
    reference: &str,
) -> Result<(String, Note, Vec<Card>, usize, Asset)> {
    let cards = attach::cards(&note);
    let mut found = cards
        .iter()
        .enumerate()
        .filter_map(|(i, c)| from_card(owner, &rel, c).filter(|a| a.reference == reference).map(|a| (i, a)));
    let (i, a) = found.next().context("no such file in this project")?;
    ensure!(found.next().is_none(), "ambiguous attachment identity; inspect the owner note");
    Ok((rel, note, cards, i, a))
}

/// Read only the selected registered owner and its current card. A file-tool
/// grant must never trigger a global index rebuild or open unrelated payloads.
pub(crate) fn resolve_registered(project: &Project, reference: &str) -> Result<Asset> {
    let index = registered_index(project)?;
    Ok(locate_registered(project, &index, reference)?.4)
}

fn registered_index(project: &Project) -> Result<Index> {
    let root = project.dir.canonicalize()?;
    let file = project.index_path();
    ensure!(
        file.canonicalize().ok().as_ref() == Some(&root.join(".pg").join("index.db")),
        "no ready project index; list local files before connecting"
    );
    let db = rusqlite::Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    Ok(Index { db })
}

fn locate_registered(
    project: &Project,
    index: &Index,
    reference: &str,
) -> Result<(String, Note, Vec<Card>, usize, Asset)> {
    use std::io::Read;
    let (owner, _) = split(reference)?;
    let db = &index.db;
    let mut q = db.prepare("SELECT path FROM notes WHERE id=?1 LIMIT 2")?;
    let paths = q.query_map([owner], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let [path] = paths.as_slice() else {
        anyhow::bail!("file owner is unknown or ambiguous; refresh the local file list")
    };
    let source = checked_relative_owner(&project.dir, path)?;
    let (f, meta) = crate::docs::local::open_regular(&source)?;
    const OWNER_LIMIT: u64 = 2 * 1024 * 1024;
    ensure!(meta.len() <= OWNER_LIMIT, "file owner record exceeds the read limit");
    let mut raw = String::new();
    f.take(OWNER_LIMIT + 1).read_to_string(&mut raw)?;
    ensure!(raw.len() as u64 == meta.len(), "owner changed while locating the file");
    let note = Note::parse(&raw);
    ensure!(note.id() == Some(owner), "registered owner changed; refresh the local file list");
    locate_card(path.clone(), note, owner, reference)
}

pub(crate) fn resolve(project: &Project, reference: &str) -> Result<Asset> {
    let (reference, pin) = reference.split_once('@').map_or((reference, None), |(r, p)| (r, Some(p)));
    let (owner_rel, _, cards, i, mut asset) = locate(project, &Index::open(project)?, reference)?;
    if let Some(pin) = pin
        && pin != asset.revision
    {
        let (name, _, _, hash) = cards[i]
            .versions
            .iter()
            .find(|(_, _, _, h)| h == pin)
            .context("that file revision is unavailable; evidence not substituted")?;
        safe_leaf(name)?;
        asset.name = name.clone();
        asset.rel = cards[i].details.as_ref().and_then(|d| d.history.get(hash).cloned()).unwrap_or_else(|| {
            Path::new(&owner_rel).parent().unwrap_or(Path::new("")).join(name).to_string_lossy().replace('\\', "/")
        });
        asset.revision = hash.clone();
    }
    Ok(asset)
}

pub(crate) fn verified_path(project: &Project, asset: &Asset) -> Result<PathBuf> {
    read_edition(project, asset).map(|(path, _)| path)
}

fn read_edition(project: &Project, asset: &Asset) -> Result<(PathBuf, Vec<u8>)> {
    let path = checked_relative(&project.dir, &asset.rel)?;
    let (file, _) = crate::docs::local::open_regular(&path)?;
    use std::io::Read;
    let mut bytes = Vec::new();
    file.take(24 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 24 * 1024 * 1024 && attach::hash(&bytes) == asset.revision,
        "the kept file changed outside its recorded revision; inspect and import it explicitly"
    );
    Ok((path, bytes))
}

fn field(s: &str, max: usize) -> Result<()> {
    ensure!(
        s.len() <= max && !s.chars().any(char::is_control),
        "file metadata exceeds its limit or contains control characters"
    );
    ensure!(crate::record::secrets::mask(s).1.is_empty(), "do not store credentials in file metadata");
    Ok(())
}

fn details<'a>(c: &'a mut Card, asset: &Asset) -> Result<&'a mut Details> {
    let (_, key) = split(&asset.reference)?;
    Ok(c.details.get_or_insert_with(|| Details { key: key.into(), ..Default::default() }))
}

fn save_owner(project: &Project, rel: &str, mut note: Note, cards: &[Card]) -> Result<()> {
    note.set_section(attach::SECTION, &attach::render(cards, rel));
    files::write_atomic(&checked_relative_owner(&project.dir, rel)?, note.render().as_bytes())
}

fn save(project: &Project, index: &mut Index, rel: &str, note: Note, cards: &[Card]) -> Result<()> {
    save_owner(project, rel, note, cards)?;
    index.refresh(project, rel)
}

pub(crate) fn annotate(
    project: &Project,
    reference: &str,
    title: Option<&str>,
    description: Option<&str>,
    tags: Option<&[String]>,
) -> Result<()> {
    annotate_inner(project, reference, None, title, description, tags, false)
}
pub(crate) fn annotate_checked(
    project: &Project,
    expected: &Asset,
    title: Option<&str>,
    description: Option<&str>,
    tags: Option<&[String]>,
) -> Result<()> {
    annotate_inner(project, &expected.reference, Some(expected), title, description, tags, false)
}
pub(crate) fn annotate_registered(
    project: &Project,
    expected: &Asset,
    title: Option<&str>,
    description: Option<&str>,
    tags: Option<&[String]>,
) -> Result<()> {
    annotate_inner(project, &expected.reference, Some(expected), title, description, tags, true)
}

fn annotate_inner(
    project: &Project,
    reference: &str,
    expected: Option<&Asset>,
    title: Option<&str>,
    description: Option<&str>,
    tags: Option<&[String]>,
    scoped: bool,
) -> Result<()> {
    ensure!(title.is_some() || description.is_some() || tags.is_some(), "choose at least one file metadata field");
    if let Some(t) = title {
        field(t, 180)?;
    }
    if let Some(d) = description {
        field(d, 900)?;
    }
    if let Some(ts) = tags {
        ensure!(ts.len() <= 16, "too many tags");
        for t in ts {
            field(t, 64)?;
        }
    }
    let _guard = files::WriteLock::take(&project.meta_dir())?;
    let mut index = if scoped { registered_index(project)? } else { Index::open(project)? };
    let (rel, note, mut cards, i, asset) =
        if scoped { locate_registered(project, &index, reference)? } else { locate(project, &index, reference)? };
    ensure!(expected.is_none_or(|e| e == &asset), "file changed since it was displayed; reopen it");
    let d = details(&mut cards[i], &asset)?;
    if let Some(t) = title {
        d.title = t.into();
    }
    if let Some(s) = description {
        d.description = s.into();
    }
    if let Some(ts) = tags {
        d.tags = ts.to_vec();
    }
    // A normal refresh can extract sibling documents from this owner.
    // The isolated client grants no permission to read those payloads.
    if scoped { save_owner(project, &rel, note, &cards) } else { save(project, &mut index, &rel, note, &cards) }
}

/// Move a managed file to a new *project-relative* path. New bytes are
/// installed with no-clobber before switching the pointer; no failure
/// removes the source. Existing alternate versions keep their locations.
pub(crate) fn relocate(project: &Project, reference: &str, destination: &str) -> Result<()> {
    relocate_inner(project, reference, None, destination, true)
}
pub(crate) fn relocate_checked(project: &Project, expected: &Asset, destination: &str) -> Result<()> {
    relocate_inner(project, &expected.reference, Some(expected), destination, true)
}
pub(crate) fn relocate_registered(project: &Project, expected: &Asset, destination: &str) -> Result<()> {
    relocate_inner(project, &expected.reference, Some(expected), destination, false)
}
/// Check only reached, non-linked components. A virtual folder need not
/// exist on disk; the logical move does not create or inspect an external path.
fn logical_destination_is_free(root: &Path, rel: &str) -> Result<bool> {
    let base = root.canonicalize()?;
    let mut at = base.clone();
    for item in rel.split('/') {
        at.push(item);
        match at.symlink_metadata() {
            Ok(m) => {
                ensure!(!m.is_symlink() && at.canonicalize()?.starts_with(&base), "choose a regular project location")
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(false)
}
fn relocate_inner(
    project: &Project,
    reference: &str,
    expected: Option<&Asset>,
    destination: &str,
    reclaim: bool,
) -> Result<()> {
    ensure!(!destination.starts_with('.'), "choose a visible, project-relative destination");
    safe_rel(destination)?;
    let _guard = files::WriteLock::take(&project.meta_dir())?;
    let mut index = if !reclaim { registered_index(project)? } else { Index::open(project)? };
    let (owner_rel, note, mut cards, i, asset) =
        if !reclaim { locate_registered(project, &index, reference)? } else { locate(project, &index, reference)? };
    ensure!(expected.is_none_or(|e| e == &asset), "file changed since it was displayed; reopen it");
    if destination == asset.rel || destination == asset.display_rel {
        return Ok(());
    }
    let logical_name =
        Path::new(destination).file_name().and_then(|name| name.to_str()).context("choose a filename")?;
    ensure!(
        Path::new(&asset.name).extension().map(|s| s.to_ascii_lowercase())
            == Path::new(logical_name).extension().map(|s| s.to_ascii_lowercase()),
        "moving a file cannot change its format"
    );
    ensure!(
        cards
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .filter_map(|(_, c)| from_card(&asset.owner, &owner_rel, c))
            .all(|other| other.display_rel != destination),
        "destination belongs to another managed file"
    );
    if !reclaim || asset.rel.starts_with(".pg-files/") {
        // A rename must not turn a local managed original into an ordinary
        // file a previously configured legacy provider would start sending.
        ensure!(logical_destination_is_free(&project.dir, destination)?, "destination exists; nothing overwritten");
        cards[i].name = logical_name.to_owned();
        let d = details(&mut cards[i], &asset)?;
        d.logical = Some(destination.to_owned());
        d.rel = Some(asset.rel.clone());
        if !reclaim {
            return save_owner(project, &owner_rel, note, &cards);
        }
        return save(project, &mut index, &owner_rel, note, &cards);
    }
    let (source, bytes) = read_edition(project, &asset)?;
    let logical_destination = destination;
    // A Markdown original must not become a project note simply because it
    // was moved. Keep its payload in the file store, with its selected path.
    let dest_storage;
    let destination = if destination.to_ascii_lowercase().ends_with(".md") {
        let (_, key) = split(reference)?;
        dest_storage = format!(".pg-files/{key}/{}/{destination}", asset.revision);
        dest_storage.as_str()
    } else {
        destination
    };
    let dest_rel = Path::new(destination);
    ensure!(logical_destination.len() <= 1024, "path too long");
    ensure!(
        source.extension().map(|s| s.to_ascii_lowercase()) == dest_rel.extension().map(|s| s.to_ascii_lowercase()),
        "moving a file cannot change its format"
    );
    let base = project.dir.canonicalize()?;
    let mut parent = base.clone();
    for component in destination.rsplit_once('/').map(|(dir, _)| dir).into_iter().flat_map(|d| d.split('/')) {
        parent.push(component);
        match parent.symlink_metadata() {
            Ok(m) => ensure!(m.is_dir() && !m.is_symlink(), "choose an ordinary destination folder"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&parent)?,
            Err(e) => return Err(e.into()),
        }
        ensure!(parent.canonicalize()?.starts_with(&base), "destination outside project");
    }
    let name = dest_rel.file_name().and_then(|n| n.to_str()).context("choose a filename")?;
    let target = parent.join(name);
    ensure!(
        target.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        "destination exists; nothing overwritten"
    );
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(&parent)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(&target).map_err(|e| e.error)?;
    cards[i].name = name.to_owned();
    let d = details(&mut cards[i], &asset)?;
    d.rel = Some(destination.to_owned());
    d.logical = Some(logical_destination.to_owned());
    // If refresh fails after the note commits, both copies remain recoverable.
    if !reclaim {
        return save_owner(project, &owner_rel, note, &cards);
    }
    save(project, &mut index, &owner_rel, note, &cards)?;
    // Another owner may deliberately refer to the same payload. Preserve
    // it in that case; otherwise retire only the bytes actually copied.
    if reclaim && !retains_path(project, &index, &asset.rel).unwrap_or(true) && fs::read(&source)? == fs::read(&target)?
    {
        fs::remove_file(source)?;
    }
    Ok(())
}

/// A historical revision in any owner is a reference too. On any uncertainty
/// the caller leaves the old bytes alone rather than removing someone's copy.
fn retains_path(project: &Project, index: &Index, target: &str) -> Result<bool> {
    let mut q=index.db.prepare("SELECT DISTINCT n.id,n.path FROM notes n JOIN chunks c ON c.path=n.path WHERE n.id IS NOT NULL AND (c.heading='Attachments' OR instr(c.text,'## Attachments')>0) UNION SELECT id,path FROM notes WHERE kind='rule' AND id IS NOT NULL")?;
    let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (owner, rel) = row?;
        let file = checked_relative_owner(&project.dir, &rel)?;
        let note = Note::parse(&fs::read_to_string(file)?);
        for card in attach::cards(&note) {
            let asset = from_card(&owner, &rel, &card).context("unreadable file card")?;
            if asset.rel == target {
                return Ok(true);
            }
            for (name, _, _, rev) in &card.versions {
                let path = card.details.as_ref().and_then(|d| d.history.get(rev)).cloned().unwrap_or_else(|| {
                    Path::new(&rel).parent().unwrap_or(Path::new("")).join(name).to_string_lossy().replace('\\', "/")
                });
                if path == target {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Only comparison keys are folded; file names, identities, citations and
/// excerpt text retain their original bytes. In particular, do not strip
/// accents or merge Turkish dotless ı with dotted i.
fn file_search_key(lower: &str) -> std::borrow::Cow<'_, str> {
    use unicode_normalization::UnicodeNormalization;
    if lower.is_ascii() {
        return lower.into();
    }
    // Unicode lowercase turns uppercase İ into i + COMBINING DOT ABOVE.
    let composed: String = lower.nfc().collect();
    if composed.contains("i\u{307}") { composed.replace("i\u{307}", "i").into() } else { composed.into() }
}

struct FileSearchTerm {
    literal: String,
    alternate: Option<String>,
    plain: bool,
}

impl FileSearchTerm {
    fn new(raw: &str) -> Self {
        let literal = raw.to_lowercase();
        let key = file_search_key(&literal);
        let alternate = (key != literal).then(|| key.into_owned());
        let plain = literal.bytes().all(|c| c.is_ascii_alphanumeric());
        Self { literal, alternate, plain }
    }
}

fn file_matches(text: &str, terms: &[FileSearchTerm]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let lower = text.to_lowercase();
    let key = std::cell::OnceCell::new();
    let dotted = std::cell::OnceCell::new();
    // Keep every literal substring match. Try ASCII words first: NFC does
    // not introduce a new ASCII letter/digit in lowercase text. Only the
    // special dotted-i mapping can create another match for these words.
    terms.iter().all(|t| {
        if lower.contains(&t.literal) {
            return true;
        }
        if t.plain {
            return t.literal.contains('i')
                && lower.contains("i\u{307}")
                && dotted.get_or_init(|| lower.replace("i\u{307}", "i")).contains(&t.literal);
        }
        (!lower.is_ascii() || t.alternate.is_some())
            && key.get_or_init(|| file_search_key(&lower)).contains(t.alternate.as_ref().unwrap_or(&t.literal))
    })
}

pub(crate) fn show(project: &Project, query: Option<&str>, budget: usize) -> Result<()> {
    let mut terms = query.unwrap_or("").split_whitespace().map(FileSearchTerm::new).collect::<Vec<_>>();
    terms.sort_by_key(|t| !t.plain);
    // One pass through approved evidence, with one lowercasing per excerpt.
    // Preserve the card order and the order of acceptance within each card.
    let mut by_source = std::collections::HashMap::<(String, String), Vec<excerpts::Excerpt>>::new();
    if !terms.is_empty() {
        for e in excerpts::load(project)? {
            if file_matches(&e.text, &terms) {
                by_source.entry((e.source.clone(), e.revision.clone())).or_default().push(e);
            }
        }
    }
    // each match as its reference and the rest of its row
    let mut matches = Vec::new();
    for asset in list(project)? {
        let hay = format!(
            "{} {} {} {} {}",
            asset.name,
            asset.display_rel,
            asset.title,
            asset.description,
            asset.tags.join(" ")
        );
        if file_matches(&hay, &terms) {
            let title = if asset.title.is_empty() { String::new() } else { format!(" · {}", asset.title) };
            let can = crate::docs::local::capabilities(Path::new(&asset.name));
            matches.push((asset.reference, format!("{}  {can}{title}", asset.display_rel)));
        } else if let Some(group) = by_source.remove(&(asset.reference.clone(), asset.revision.clone())) {
            for e in group {
                matches.push((
                    format!("{}@{}#{}", asset.reference, asset.revision, e.selector),
                    format!("{} · {}: {}", asset.name, e.origin, crate::output::one_line(&e.text, 180)),
                ));
            }
        }
    }
    print!("{}", listing(&matches, query, budget));
    Ok(())
}

/// The rows that fit the budget, then how many were left out. A reference is
/// never shortened: when no row fits, the first one is given alone.
fn listing(matches: &[(String, String)], query: Option<&str>, budget: usize) -> String {
    let mut output = crate::output::Budget::new(budget);
    let Some((first, _)) = matches.first() else {
        output.add("No matching managed files in this project.");
        return output.out;
    };
    let rows: Vec<String> = matches.iter().map(|(reference, rest)| format!("{reference}  {rest}")).collect();
    let more = |left: usize| {
        let command = query.map_or("pg ls --files".to_string(), |q| format!("pg find --files \"{q}\""));
        format!("+{left} more: {command} --budget {}", budget.saturating_mul(2))
    };
    let cost = |text: &str| crate::output::tokens(text);
    let mut spent = 0;
    let mut shown = 0;
    let mut fits_with_more = 0;
    for row in &rows {
        spent += cost(row);
        if spent > budget {
            break;
        }
        shown += 1;
        if spent + cost(&more(rows.len() - shown)) <= budget {
            fits_with_more = shown;
        }
    }
    if shown < rows.len() && fits_with_more > 0 {
        shown = fits_with_more;
    }
    for row in &rows[..shown] {
        output.add(row);
    }
    if shown == 0 {
        let _ = output.add(first)
            || output.add(&format!("{}; raise --budget.", crate::output::count(rows.len() as i64, "matching file")));
    } else if shown < rows.len() {
        output.add(&more(rows.len() - shown));
    }
    output.out
}
