//! Keep the paths on an attachment card valid as an owner note or a folder
//! moves. Scope never follows a project-to-project note move implicitly.
use super::*;

struct Rewrite {
    path: String,
    before: String,
    after: String,
}
pub(crate) struct MovePlan(Vec<Rewrite>);

// A live folder can be recreated while its predecessor is archived. Only
// outside owners need disambiguation; restoring the folder isn't a reason
// to inspect every managed file in the project.
enum Edition {
    Missing,
    Present(String),
    Unknown,
}

fn disk_edition(root: &Path, rel: &str, boundary: Option<&ProjectBoundary>) -> Edition {
    use std::io::{Error, ErrorKind, Read};
    let path = match checked_relative(root, rel) {
        Ok(path) => path,
        Err(e) if e.downcast_ref::<Error>().is_some_and(|e| e.kind() == ErrorKind::NotFound) => {
            return Edition::Missing;
        }
        Err(_) => return Edition::Unknown,
    };
    if boundary.is_some_and(|b| b.excludes(&path)) {
        return Edition::Unknown;
    }
    // Same local, regular-file and size limits as a pinned read. Don't
    // adopt an unverified destination if an edition is unreadable or grows.
    let Ok((file, meta)) = crate::docs::local::open_regular(&path) else { return Edition::Unknown };
    let mut bytes = Vec::new();
    match file.take(meta.len() + 1).read_to_end(&mut bytes) {
        Ok(n) if n as u64 == meta.len() => Edition::Present(attach::hash(&bytes)),
        _ => Edition::Unknown,
    }
}

/// Under both project write locks, before any filesystem rename.
pub(crate) fn move_plan(project: &Project, from: &str, to: &str, folder: bool, cross: bool) -> Result<MovePlan> {
    let prefix = format!("{}/", from.trim_end_matches('/'));
    let mapped = |p: &str| -> String {
        if p == from {
            to.to_owned()
        } else if folder && let Some(rest) = p.strip_prefix(&prefix) {
            format!("{}/{rest}", to.trim_end_matches('/'))
        } else {
            p.to_owned()
        }
    };
    let mut owners = if folder {
        let idx = Index::open(project)?;
        let mut stmt=idx.db.prepare("SELECT DISTINCT path FROM chunks WHERE heading='Attachments' OR instr(text,'## Attachments')>0 UNION SELECT path FROM notes WHERE kind='rule'")?;
        stmt.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        vec![from.to_string()]
    };
    if folder && from.starts_with(".archive/") {
        owners.extend(
            crate::project::scan::notes(&project.dir.join(from))
                .into_iter()
                .map(|n| format!("{}/{}", from.trim_end_matches('/'), n.rel)),
        );
        owners.sort();
        owners.dedup();
    }
    let logical_from = from.strip_prefix(".archive/").unwrap_or(from);
    let visible_prefix = format!("{}/", logical_from.trim_end_matches('/'));
    // Archived notes are inactive. Their previously registered physical
    // paths are project-relative to the original visible owner, not to the archive.
    let moved_file = |p: &str| -> String {
        if folder && let Some(rest) = p.strip_prefix(&visible_prefix) {
            format!("{}/{rest}", to.trim_end_matches('/'))
        } else {
            mapped(p)
        }
    };
    let restoring = folder && from.starts_with(".archive/");
    let archive = if restoring {
        let path = project.dir.canonicalize()?.join(".archive");
        ensure!(path.canonicalize()? == path, "the project archive must be a local folder");
        Some((path, ProjectBoundary::for_project(&project.dir)))
    } else {
        None
    };
    // Several owners or editions may share a path. Compare each of its
    // live and archived payloads at most once under the project write lock.
    let mut observed = std::collections::HashMap::new();
    let mut rewrites = Vec::new();
    for rel in owners {
        let p = project.dir.join(&rel);
        let Some(bytes) = files::regular_note_bytes(&p)? else { continue };
        let before = String::from_utf8(bytes)?;
        if !before.contains("## Attachments") {
            continue;
        }
        let mut note = Note::parse(&before);
        let mut cards = attach::cards(&note);
        if cards.is_empty() {
            continue;
        }
        let owner = note.id().context("managed owner note has no stable identity; cannot move safely")?.to_owned();
        let next_note = mapped(&rel);
        let note_moves = next_note != rel;
        let mut physical = |path: &str, revision: &str| -> String {
            let target = moved_file(path);
            if target == path || note_moves || cross {
                return target;
            }
            let Some((archived, boundary)) = &archive else { return target };
            let key = |in_archive: bool| (in_archive, path.to_owned());
            let old = observed.entry(key(true)).or_insert_with(|| disk_edition(archived, path, boundary.as_ref()));
            if !matches!(old, Edition::Present(hash) if hash == revision) {
                return path.to_owned();
            }
            let live =
                observed.entry(key(false)).or_insert_with(|| disk_edition(&project.dir, path, boundary.as_ref()));
            if matches!(live, Edition::Missing) || matches!(live, Edition::Present(hash) if hash != revision) {
                target
            } else {
                path.to_owned()
            }
        };
        let mut changed = false;
        for card in &mut cards {
            let visible_owner = rel.strip_prefix(".archive/").unwrap_or(&rel);
            let a = from_card(&owner, visible_owner, card).context("unreadable managed file card; move cancelled")?;
            let next = physical(&a.rel, &a.revision);
            let version_paths = card
                .versions
                .iter()
                .map(|(name, _, _, rev)| {
                    let path = card.details.as_ref().and_then(|d| d.history.get(rev)).cloned().unwrap_or_else(|| {
                        Path::new(visible_owner)
                            .parent()
                            .unwrap_or(Path::new(""))
                            .join(name)
                            .to_string_lossy()
                            .replace('\\', "/")
                    });
                    let dest = physical(&path, rev);
                    (rev.clone(), path, dest)
                })
                .collect::<Vec<_>>();
            // A revised file may live in the immutable store while its
            // original visible path is represented by one historical pin.
            // Follow that label only when its own matching physical edition
            // actually moves, not merely another pin from the same folder.
            let display_moves_with_history =
                version_paths.iter().any(|(_, old, new)| old == &a.display_rel && old != new);
            let display = if !restoring || note_moves || cross || next != a.rel || display_moves_with_history {
                moved_file(&a.display_rel)
            } else {
                a.display_rel.clone()
            };
            let path_moves =
                display != a.display_rel || next != a.rel || version_paths.iter().any(|(_, old, new)| old != new);
            if !(note_moves || path_moves) {
                continue;
            }
            ensure!(
                !cross,
                "this move would cross a project boundary with managed files; explicitly import the selected files in the destination instead"
            );
            let d = details(card, &a)?;
            d.rel = Some(next);
            d.logical = Some(display);
            for (rev, _, target) in version_paths {
                d.history.insert(rev, target);
            }
            changed = true;
        }
        if changed {
            note.set_section(attach::SECTION, &attach::render(&cards, &next_note));
            rewrites.push(Rewrite { path: next_note, before, after: note.render() });
        }
    }
    Ok(MovePlan(rewrites))
}

impl MovePlan {
    /// Install the new note pointers only after the raw rename. If a write
    /// fails, restore our prior writes before moving the original path back.
    pub(crate) fn commit(self, project: &Project, from: &Path, to: &Path) -> Result<()> {
        for (i, row) in self.0.iter().enumerate() {
            let path = project.dir.join(&row.path);
            let result = (|| -> Result<()> {
                let current = files::regular_note_bytes(&path)?.context("moved owner note missing")?;
                ensure!(current == row.before.as_bytes(), "owner changed outside Paragma during the move");
                files::write_atomic(&path, row.after.as_bytes())
            })();
            if let Err(e) = result {
                for prior in self.0[..i].iter().rev() {
                    let p = project.dir.join(&prior.path);
                    let bytes = files::regular_note_bytes(&p)?.context("cannot verify rollback owner")?;
                    ensure!(bytes == prior.after.as_bytes(), "external edit preserved; moved files require review");
                    files::write_atomic(&p, prior.before.as_bytes())?;
                }
                ensure!(
                    from.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                    "previous location now occupied; inspect both paths"
                );
                crate::safe::rename(to, from).context("could not roll back the file move; inspect both locations")?;
                return Err(e.context("file move rolled back"));
            }
        }
        Ok(())
    }
}
