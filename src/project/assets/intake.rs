//! Explicit, preflighted file intake. Payloads are immutable; the owner
//! note is the commit point, so interruption cannot expose a half-import.
use super::*;
use crate::index::update_note;
use crate::output::{date, now};
use std::io::{Read, Write};

pub(in crate::project) fn payload(project: &Project, key: &str, name: &str, bytes: &[u8]) -> Result<(String, String)> {
    safe_leaf(name)?;
    ensure!(valid_key(key), "invalid file identity");
    let hash = attach::hash(bytes);
    let rel = format!(".pg-files/{key}/{hash}/{name}");
    let root = project.dir.canonicalize()?;
    let mut parent = root.clone();
    for part in [".pg-files", key, &hash] {
        parent.push(part);
        match parent.symlink_metadata() {
            Ok(m) => ensure!(m.is_dir() && !m.is_symlink(), "not an ordinary file-store directory"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&parent)?,
            Err(e) => return Err(e.into()),
        }
        ensure!(parent.canonicalize()?.starts_with(&root), "file-store directory moved");
    }
    let dest = parent.join(name);
    if dest.symlink_metadata().is_ok() {
        ensure!(
            fs::read(checked_relative(&project.dir, &rel)?)? == bytes,
            "existing revision differs; nothing overwritten"
        );
    } else {
        let mut tmp = tempfile::NamedTempFile::new_in(&parent)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&dest).map_err(|e| e.error)?;
    }
    Ok((rel, hash))
}

struct Input {
    name: String,
    bytes: Vec<u8>,
    hash: String,
}
fn inputs(project: &Project, paths: &[PathBuf]) -> Result<Vec<Input>> {
    ensure!((1..=24).contains(&paths.len()), "select between 1 and 24 files per batch");
    let private = ProjectBoundary::for_project(&project.dir);
    let mut all = Vec::new();
    let mut total = 0;
    for path in paths {
        let name = path.file_name().and_then(|s| s.to_str()).context("choose a file with a UTF-8 name")?.to_owned();
        safe_leaf(&name)?;
        let actual = path.canonicalize()?;
        if let Some(scope) = &private {
            ensure!(
                !scope.excludes(&actual)
                    && (!scope.data_path(&actual) || actual.starts_with(project.dir.canonicalize()?)),
                "source is outside the authorized Project scope"
            );
        }
        let (f, m) = crate::docs::local::open_regular(path)?;
        total += m.len();
        ensure!(total <= 64 * 1024 * 1024, "select at most 64 MiB in one batch");
        let mut bytes = Vec::with_capacity(m.len() as usize);
        f.take(m.len() + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 == m.len(), "file changed during intake");
        if let Ok(text) = std::str::from_utf8(&bytes)
            && !text.contains('\0')
        {
            ensure!(
                crate::record::secrets::mask(text).1.is_empty(),
                "file contains a recognizable credential; nothing imported"
            );
        } else if crate::docs::Kind::of(path).is_some() {
            ensure!(
                crate::record::secrets::mask(&crate::docs::text(path)?).1.is_empty(),
                "document contains a recognizable credential; nothing imported"
            );
        }
        let hash = attach::hash(&bytes);
        all.push(Input { name, bytes, hash });
    }
    Ok(all)
}

pub(crate) fn preview_import(project: &Project, note_rel: &str, paths: &[PathBuf]) -> Result<(String, Vec<String>)> {
    import_checked(project, note_rel, paths, false, None)
}
pub(crate) fn apply_import(project: &Project, note_rel: &str, paths: &[PathBuf], receipt: &str) -> Result<Vec<String>> {
    import_checked(project, note_rel, paths, true, Some(receipt)).map(|(_, lines)| lines)
}
pub(crate) fn import_many(project: &Project, note_rel: &str, paths: &[PathBuf], apply: bool) -> Result<Vec<String>> {
    import_checked(project, note_rel, paths, apply, None).map(|(_, lines)| lines)
}
fn import_checked(
    project: &Project,
    note_rel: &str,
    paths: &[PathBuf],
    apply: bool,
    expected: Option<&str>,
) -> Result<(String, Vec<String>)> {
    ensure!(
        !note_rel.is_empty() && note_rel.split('/').all(|s| super::super::check_name(s).is_ok()),
        "invalid owner note"
    );
    let rel = if note_rel.ends_with(".md") { note_rel.to_string() } else { format!("{note_rel}.md") };
    let all = inputs(project, paths)?;
    let owner_text = if project.dir.join(&rel).symlink_metadata().is_ok() {
        Some(fs::read_to_string(checked_relative_owner(&project.dir, &rel)?)?)
    } else {
        None
    };
    let observed = owner_text.as_ref().map(|s| Note::parse(s).render());
    let manifest: Vec<_> = all.iter().map(|a| (&a.name, files::digest(&a.bytes))).collect();
    let ticket = files::digest(&serde_json::to_vec(&(&project.name, &rel, &observed, &manifest))?);
    if let Some(expected) = expected {
        ensure!(expected == ticket, "source files or owner note changed; preview the batch again");
    }
    if !apply {
        let existing = owner_text.map(|s| attach::cards(&Note::parse(&s))).unwrap_or_default();
        let mut seen: Vec<(String, String)> = existing.into_iter().map(|c| (c.name, c.hash)).collect();
        return Ok((
            ticket,
            all.iter()
                .map(|a| {
                    let pair = (a.name.clone(), a.hash.clone());
                    let duplicate = seen.contains(&pair);
                    seen.push(pair);
                    format!(
                        "{} · {} · {} · {}",
                        a.name,
                        attach::size(a.bytes.len() as u64),
                        crate::docs::local::capabilities(Path::new(&a.name)),
                        if duplicate { "already selected or kept" } else { "would keep" }
                    )
                })
                .collect(),
        ));
    }
    owner_directory(project, &rel)?;
    let (owner, keys) = update_note(project, &rel, |note, exists, _| {
        if expected.is_some() {
            ensure!(observed == exists.then(|| note.render()), "owner note changed after preview; nothing imported");
        }
        if !exists {
            note.props.set_text("type", "note");
            note.props.set_text("title", Path::new(&rel).file_stem().unwrap_or_default().to_string_lossy());
        }
        let mut cards = attach::cards(note);
        let mut keys = Vec::new();
        let mut names = std::collections::BTreeMap::new();
        for c in &cards {
            names.insert(c.name.clone(), c.hash.clone());
        }
        for input in &all {
            ensure!(
                names.get(&input.name).is_none_or(|hash| hash == &input.hash),
                "a file with that name already exists; select a new name or revise explicitly"
            );
            names.insert(input.name.clone(), input.hash.clone());
        }
        for input in &all {
            if let Some(c) = cards.iter().find(|c| c.name == input.name && c.hash == input.hash) {
                // Exact equality, not just a digest, decides whether a copy is a duplicate.
                let a = from_card(note.id().unwrap_or("pending"), &rel, c).context("invalid existing file card")?;
                ensure!(
                    fs::read(checked_relative(&project.dir, &a.rel)?)? == input.bytes,
                    "same-name revision differs; inspect both before import"
                );
                keys.push(
                    c.details
                        .as_ref()
                        .map(|d| d.key.clone())
                        .unwrap_or_else(|| a.reference.rsplit(':').next().unwrap_or_default().to_owned()),
                );
                continue;
            }
            ensure!(
                !cards.iter().any(|c| c.name == input.name),
                "a file with that name already exists; revise it explicitly or select a new name"
            );
            let key = new_key()?;
            let (rel, hash) = payload(project, &key, &input.name, &input.bytes)?;
            cards.push(Card {
                name: input.name.clone(),
                size: input.bytes.len() as u64,
                date: date(now()),
                source: String::new(),
                hash,
                versions: Vec::new(),
                details: Some(Details { key: key.clone(), rel: Some(rel), ..Default::default() }),
            });
            keys.push(key);
        }
        note.set_section(attach::SECTION, &attach::render(&cards, &rel));
        Ok(keys)
    })?;
    Ok((ticket, keys.into_iter().map(|key| format!("file:{owner}:{key}")).collect()))
}

pub(crate) fn revise_text(project: &Project, pinned: &str, text: &str) -> Result<()> {
    revise(project, pinned, None, text)
}

pub(crate) fn revise_text_checked(project: &Project, expected: &Asset, text: &str) -> Result<()> {
    revise(project, &format!("{}@{}", expected.reference, expected.revision), Some(expected), text)
}

fn revise(project: &Project, pinned: &str, expected: Option<&Asset>, text: &str) -> Result<()> {
    let (reference, pin) = pinned
        .split_once('@')
        .context("use the displayed reference@revision to edit; inspect the current source first")?;
    ensure!(
        text.len() <= 1024 * 1024 && !text.contains('\0') && crate::record::secrets::mask(text).1.is_empty(),
        "choose bounded UTF-8 text without recognizable credentials"
    );
    let _guard = files::WriteLock::take(&project.meta_dir())?;
    let mut index = if expected.is_some() { registered_index(project)? } else { Index::open(project)? };
    let (owner_rel, note, mut cards, i, asset) = if expected.is_some() {
        locate_registered(project, &index, reference)?
    } else {
        locate(project, &index, reference)?
    };
    ensure!(
        asset.revision == pin && expected.is_none_or(|e| e == &asset),
        "the file changed since review; fetch its current state"
    );
    ensure!(
        crate::docs::local::editable_text(Path::new(&asset.name)),
        "binary originals are not edited; use annotations or a separate output"
    );
    let (_, before) = read_edition(project, &asset)?;
    ensure!(std::str::from_utf8(&before).is_ok() && !before.contains(&0), "current file is not editable UTF-8");
    if before == text.as_bytes() {
        return Ok(());
    }
    let (_, key) = split(reference)?;
    let (new_rel, hash) = payload(project, key, &asset.name, text.as_bytes())?;
    let c = &mut cards[i];
    ensure!(c.versions.len() < 24, "file history is full; keep a separate output");
    let (old_name, old_size, old_date, old_hash) =
        (c.name.clone(), before.len() as u64, c.date.clone(), c.hash.clone());
    c.versions.push((old_name, old_size, old_date, old_hash.clone()));
    let d = details(c, &asset)?;
    d.history.insert(old_hash, asset.rel.clone());
    d.rel = Some(new_rel);
    d.logical = Some(asset.display_rel.clone());
    c.hash = hash;
    c.date = date(now());
    c.size = text.len() as u64;
    if expected.is_some() {
        save_owner(project, &owner_rel, note, &cards)
    } else {
        save(project, &mut index, &owner_rel, note, &cards)
    }
}
