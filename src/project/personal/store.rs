//! A User scope is not a project. Keep readable per-record Markdown files
//! and commit their small manifest last. Interrupted edits cannot make a
//! partly written category or an unreferenced note visible to a reader.

use super::{Home, MAX_RECORDS, Personal, Preference, files, fold, raw};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const MARK: &str = "<!-- paragma:user-note 1\n";
// A split Markdown profile has per-record headers, paths and manifest rows.
// Give every admissible 1 MiB legacy profile room for those, including JSON
// escaping in the independent note metadata. Limits are then enforced on
// every subsequent read and write, not on the number of legacy note files.
const NOTE_LIMIT: u64 = 128 * 1024;
const USER_BYTES: u64 = 8 * 1024 * 1024;
const MANIFEST_BYTES: u64 = 6 * 1024 * 1024;
const MANIFEST: &str = ".manifest.json";

#[derive(PartialEq, Eq)]
pub(crate) struct StoreStamp {
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    size: u64,
    #[cfg(unix)]
    inode: u64,
}

pub(crate) fn stamp(home: &Home) -> Option<StoreStamp> {
    let meta = fs::symlink_metadata(home.root.join("user").join(MANIFEST)).ok()?;
    if !single(&meta) {
        return None;
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(StoreStamp {
        modified: meta.modified().ok(),
        created: meta.created().ok(),
        size: meta.len(),
        #[cfg(unix)]
        inode: meta.ino(),
    })
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Ref {
    id: u64,
    category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    revision: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u8,
    next: u64,
    #[serde(default = "super::default_name")]
    display_name: String,
    categories: Vec<String>,
    tags: Vec<String>,
    cue: String,
    legacy_digest: Option<String>,
    files: Vec<Ref>,
}

fn directory(path: &Path, create: bool) -> Result<bool> {
    let check = || -> Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                ensure!(meta.is_dir(), "User storage requires a real directory");
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(meta.file_attributes() & 0x400 == 0, "User storage cannot use junctions or reparse points");
                }
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).context("inspect User storage"),
        }
    };
    if !check()? && create {
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).context("create User directory"),
        }
    }
    check()
}

fn single(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.is_file() && meta.nlink() == 1
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.is_file() && meta.file_attributes() & 0x400 == 0
    }
    #[cfg(not(any(unix, windows)))]
    meta.is_file()
}

fn read(path: &Path, limit: u64) -> Result<Option<String>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("inspect User file"),
    };
    ensure!(single(&meta) && meta.len() <= limit, "User file is not a bounded regular file");
    let file = File::open(path).context("open User file")?;
    ensure!(single(&file.metadata()?), "User file changed");
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text).context("read User Markdown")?;
    ensure!(text.len() as u64 <= limit, "User file exceeds its limit");
    Ok(Some(text))
}

fn slug(label: &str) -> String {
    let slug: String = fold(label).chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(30).collect();
    slug.trim_matches('-').to_owned()
}

fn component(label: &str) -> String {
    format!("c-{}-{}", slug(label), &files::digest(fold(label).as_bytes())[..10])
}

impl Ref {
    fn path(&self, root: &Path, create: bool) -> Result<PathBuf> {
        ensure!(
            self.id > 0
                && self.revision.len() == 20
                && self.revision.as_bytes().iter().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "invalid User note reference"
        );
        let mut dir = root.join("notes");
        ensure!(directory(&dir, create)?, "User notes directory is missing");
        for segment in self.category.split('/').take(8) {
            dir.push(component(segment));
            ensure!(directory(&dir, create)?, "User category directory is missing");
        }
        let title =
            self.title.as_deref().map(slug).filter(|s| !s.is_empty()).map(|s| format!("-{s}")).unwrap_or_default();
        Ok(dir.join(format!("p{}{title}-{}.md", self.id, self.revision)))
    }
}

fn encode(note: &Preference) -> Result<String> {
    let mut meta = note.clone();
    meta.text.clear();
    // A JSON-string '>' could otherwise terminate the metadata comment.
    let metadata = serde_json::to_string(&meta)?.replace("-->", "--\\u003e");
    Ok(format!("{MARK}{metadata}\n-->\n\n{}", note.text))
}

fn parse(text: &str) -> Result<Preference> {
    let text = text.strip_prefix(MARK).context("invalid User note header")?;
    let (head, content) = text.split_once("\n-->\n\n").context("invalid User note metadata")?;
    let mut note: Preference = serde_json::from_str(head)?;
    note.text = content.to_owned();
    Ok(note)
}

struct Snapshot {
    personal: Personal,
    manifest: Option<String>,
    legacy_digest: Option<String>,
    disk: HashMap<PathBuf, String>,
    /// Notes whose file cannot be read: left as they are, and said.
    broken: Vec<(Ref, String)>,
}

/// One damaged file hides one note, not all of them.
fn say_broken(broken: &[(Ref, String)]) {
    static SAID: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
    for (_, what) in broken {
        if SAID.lock().is_ok_and(|mut said| said.insert(what.clone())) {
            crate::output::warn(&format!("a personal note cannot be read and is left out: {what}"));
        }
    }
}

/// The list of notes made again from the notes themselves, when it was lost
/// or damaged: of each, the version saved last.
fn rebuilt(home: &Home, root: &Path) -> Result<Option<Manifest>> {
    let mut found: HashMap<u64, (i64, Ref)> = HashMap::new();
    let mut folders = vec![root.join("notes")];
    let mut tags = BTreeSet::new();
    while let Some(dir) = folders.pop() {
        if !directory(&dir, false).unwrap_or(false) {
            continue;
        }
        for e in fs::read_dir(&dir).context("list User notes")?.flatten() {
            let path = e.path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let Some(note) = read(&path, NOTE_LIMIT).ok().flatten().and_then(|t| parse(&t).ok()) else { continue };
            let Some(revision) = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit('-').next()) else {
                continue;
            };
            let entry = Ref {
                id: note.id,
                category: note.category.clone(),
                title: note.title.clone(),
                revision: revision.to_string(),
            };
            if entry.path(root, false).ok().as_ref() != Some(&path) {
                continue;
            }
            if found.get(&note.id).is_none_or(|(at, _)| *at < note.updated) {
                tags.extend(note.tags.iter().cloned());
                found.insert(note.id, (note.updated, entry));
            }
        }
    }
    if found.is_empty() {
        return Ok(None);
    }
    let empty = Personal::decode(None)?;
    let mut files: Vec<Ref> = found.into_values().map(|(_, r)| r).collect();
    files.sort_by_key(|r| r.id);
    let mut categories = empty.categories;
    for r in &files {
        if !categories.iter().any(|c| fold(c) == fold(&r.category)) {
            categories.push(r.category.clone());
        }
    }
    let mut all_tags = empty.tags;
    for t in tags {
        if !all_tags.iter().any(|x| fold(x) == fold(&t)) {
            all_tags.push(t);
        }
    }
    Ok(Some(Manifest {
        format: 1,
        next: files.last().map_or(1, |r| r.id + 1),
        display_name: empty.display_name,
        categories,
        tags: all_tags,
        cue: empty.cue,
        legacy_digest: raw(home)?.as_ref().map(|s| files::digest(s.as_bytes())),
        files,
    }))
}

fn snapshot(home: &Home, root: &Path, manifest: Option<String>) -> Result<Snapshot> {
    // lost, or cut in the middle; another pg's list, which is whole, is not
    // touched
    let damaged = manifest.as_deref().is_none_or(|t| serde_json::from_str::<serde_json::Value>(t).is_err());
    let again = if damaged { rebuilt(home, root)? } else { None };
    if manifest.is_none() && again.is_none() {
        let legacy = raw(home)?;
        return Ok(Snapshot {
            personal: Personal::decode(legacy.as_deref())?,
            manifest: None,
            legacy_digest: legacy.as_ref().map(|s| files::digest(s.as_bytes())),
            disk: HashMap::new(),
            broken: Vec::new(),
        });
    }
    let loaded = match again {
        Some(m) => m,
        None => parse_manifest(manifest.as_deref().unwrap_or_default())?,
    };
    let mut broken = Vec::new();
    let mut disk = HashMap::new();
    let mut notes = Vec::new();
    let mut total = 0;
    for entry in loaded.files {
        let file = match entry.path(root, false) {
            Ok(file) => file,
            Err(e) => {
                let said = format!("p{} ({e:#})", entry.id);
                broken.push((entry, said));
                continue;
            }
        };
        let read_one = || -> Result<(String, Preference)> {
            let bytes = read(&file, NOTE_LIMIT)?.context("a User note is missing")?;
            let record = parse(&bytes)?;
            ensure!(
                record.id == entry.id && record.category == entry.category && record.title == entry.title,
                "User note metadata disagrees with its manifest"
            );
            Ok((bytes, record))
        };
        let (bytes, record) = match read_one() {
            Ok(one) => one,
            Err(e) => {
                broken.push((entry, format!("{} ({e:#})", file.display())));
                continue;
            }
        };
        total += bytes.len();
        ensure!(total as u64 <= USER_BYTES, "User notes exceed 8 MiB");
        ensure!(disk.insert(file, files::digest(bytes.as_bytes())).is_none(), "duplicated User note path");
        notes.push(record);
    }
    let personal = Personal {
        next: loaded.next,
        records: notes,
        categories: loaded.categories,
        tags: loaded.tags,
        display_name: loaded.display_name,
        cue: loaded.cue,
    };
    personal.validate()?;
    Ok(Snapshot { personal, manifest, legacy_digest: loaded.legacy_digest, disk, broken })
}

fn parse_manifest(text: &str) -> Result<Manifest> {
    let decoded: Manifest = serde_json::from_str(text).context("read User manifest")?;
    ensure!(decoded.format == 1 && decoded.files.len() <= MAX_RECORDS, "unsupported User manifest");
    Ok(decoded)
}

pub(super) fn read_note(home: &Home, id: u64) -> Result<Preference> {
    let root = home.root.join("user");
    if !directory(&root, false)? {
        return Ok(Personal::decode(raw(home)?.as_deref())?.get(id)?.clone());
    }
    let manifest = root.join(MANIFEST);
    for _ in 0..4 {
        let before = read(&manifest, MANIFEST_BYTES)?;
        let selected = (|| -> Result<Preference> {
            let Some(blob) = &before else {
                return Ok(Personal::decode(raw(home)?.as_deref())?.get(id)?.clone());
            };
            let data = parse_manifest(blob)?;
            let mut choices = data.files.iter().filter(|r| r.id == id);
            let reference = choices.next().with_context(|| format!("no preference p{id}"))?;
            ensure!(choices.next().is_none(), "duplicated User note ID");
            let path = reference.path(&root, false)?;
            let bytes = read(&path, NOTE_LIMIT)?.context("a User note is missing")?;
            let record = parse(&bytes)?;
            ensure!(
                record.id == id && record.category == reference.category && record.title == reference.title,
                "User note metadata disagrees with its manifest"
            );
            let personal = Personal {
                next: data.next,
                records: vec![record],
                categories: data.categories,
                tags: data.tags,
                display_name: data.display_name,
                cue: data.cue,
            };
            personal.validate()?;
            personal.records.into_iter().next().context("User note is missing")
        })();
        if read(&manifest, MANIFEST_BYTES)? == before {
            // (a damaged list or note: as the whole memory reads it)
            return selected.or_else(|_| Ok(load(home)?.get(id)?.clone()));
        }
    }
    anyhow::bail!("User memory changed repeatedly; retry the command")
}

pub(super) fn load(home: &Home) -> Result<Personal> {
    let root = home.root.join("user");
    if !directory(&root, false)? {
        return Personal::decode(raw(home)?.as_deref());
    }
    let manifest = root.join(MANIFEST);
    // A concurrent writer may retire the notes in the previously observed
    // manifest. Repeat on a changed manifest instead of using partial data.
    for _ in 0..4 {
        let before = read(&manifest, MANIFEST_BYTES)?;
        let loaded = snapshot(home, &root, before.clone());
        if read(&manifest, MANIFEST_BYTES)? == before {
            return loaded.map(|state| {
                say_broken(&state.broken);
                state.personal
            });
        }
    }
    anyhow::bail!("User memory changed repeatedly; retry the command")
}

pub(super) fn change<T>(home: &Home, edit: impl FnOnce(&mut Personal) -> Result<T>) -> Result<T> {
    fs::create_dir_all(&home.root)?;
    let root = home.root.join("user");
    directory(&root, true)?;
    let lock = root.join("lock");
    if let Ok(meta) = fs::symlink_metadata(&lock) {
        ensure!(single(&meta), "User lock is not a regular file");
    }
    let _lock = files::WriteLock::take(&root)?;
    let manifest_file = root.join(MANIFEST);
    let before = read(&manifest_file, MANIFEST_BYTES)?;
    // Also honour the legacy writer's lock during the one-time import.
    // The old file is never edited by this binary.
    let legacy_lock = if before.is_none() && raw(home)?.is_some() {
        let legacy = home.root.join(".personal");
        directory(&legacy, true)?;
        if let Ok(meta) = fs::symlink_metadata(legacy.join("lock")) {
            ensure!(single(&meta), "legacy preference lock is not a regular file");
        }
        Some(files::WriteLock::take(&legacy)?)
    } else {
        None
    };
    let Snapshot { mut personal, manifest, legacy_digest, disk, broken } = snapshot(home, &root, before)?;
    let answer = edit(&mut personal)?;
    personal.validate()?;
    let mut entries = Vec::new();
    let mut retained = BTreeSet::new();
    let mut total = 0;
    for note in &personal.records {
        let text = encode(note)?;
        total += text.len();
        ensure!(text.len() as u64 <= NOTE_LIMIT && total as u64 <= USER_BYTES, "User notes exceed their storage limit");
        let digest = files::digest(text.as_bytes());
        let entry = Ref {
            id: note.id,
            category: note.category.clone(),
            title: note.title.clone(),
            revision: digest[..20].into(),
        };
        let path = entry.path(&root, true)?;
        // Unchanged files already belong to the loaded snapshot. They are
        // checked below, close to the manifest commit, without a second
        // redundant check while building the unchanged output references.
        if disk.get(&path) != Some(&digest) {
            let old = read(&path, NOTE_LIMIT)?;
            ensure!(
                old.as_ref().is_none_or(|s| s == &text),
                "a User note was edited directly; reopen it before saving"
            );
            if old.is_none() {
                files::write_private_atomic(&path, text.as_bytes())?;
            }
        }
        retained.insert(path);
        entries.push(entry);
    }
    say_broken(&broken);
    entries.extend(broken.into_iter().map(|(entry, _)| entry));
    let importing = manifest.is_none();
    let next = Manifest {
        format: 1,
        next: personal.next,
        categories: personal.categories,
        tags: personal.tags,
        display_name: personal.display_name,
        cue: personal.cue,
        legacy_digest,
        files: entries,
    };
    for (path, digest) in &disk {
        ensure!(
            read(path, NOTE_LIMIT)?.is_some_and(|s| files::digest(s.as_bytes()) == *digest),
            "a User note changed while saving; reread it first"
        );
    }
    if importing {
        ensure!(
            raw(home)?.as_ref().map(|s| files::digest(s.as_bytes())) == next.legacy_digest,
            "legacy preferences changed while importing; rerun this User command"
        );
    }
    ensure!(read(&manifest_file, MANIFEST_BYTES)? == manifest, "User manifest changed while saving");
    let next = format!("{}\n", serde_json::to_string_pretty(&next)?);
    ensure!(next.len() as u64 <= MANIFEST_BYTES, "User manifest exceeds 6 MiB");
    if manifest.as_deref() != Some(&next) {
        files::write_private_atomic(&manifest_file, next.as_bytes())?;
    }
    if importing && legacy_lock.is_some() {
        eprintln!("Imported legacy preferences into User. The original preferences.md is unchanged.");
    }
    for (path, digest) in disk {
        if !retained.contains(&path)
            && read(&path, NOTE_LIMIT).ok().flatten().is_some_and(|s| files::digest(s.as_bytes()) == digest)
            && let Err(err) = fs::remove_file(&path)
        {
            eprintln!("User memory saved, but a retired local note file could not be removed: {:?}", err.kind());
        }
    }
    Ok(answer)
}

/// Where a text that another one took the place of is kept.
const REPLACED: &str = "replaced.md";

/// Keeps what a note said before other words took its place.
pub fn keep_replaced(home: &Home, id: u64, text: &str) -> Result<()> {
    let file = home.root.join("user").join(REPLACED);
    let old = read(&file, USER_BYTES)?.unwrap_or_else(|| "# What personal notes said before\n".into());
    let line = format!("- p{id} ({}): {}", crate::output::date(crate::output::now()), text.replace('\n', " "));
    files::write_private_atomic(&file, format!("{}\n{line}\n", old.trim_end()).as_bytes())
}

/// A note that is forgotten is forgotten here too.
pub fn forget_replaced(home: &Home, id: u64) -> Result<()> {
    let file = home.root.join("user").join(REPLACED);
    let Some(old) = read(&file, USER_BYTES)? else { return Ok(()) };
    let mark = format!("- p{id} (");
    let kept: String = old.lines().filter(|l| !l.starts_with(&mark)).map(|l| format!("{l}\n")).collect();
    if kept != old { files::write_private_atomic(&file, kept.as_bytes()) } else { Ok(()) }
}
