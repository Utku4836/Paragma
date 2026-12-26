//! Keep the paths on an attachment card valid as an owner note or a folder
//! moves. Scope never follows a project-to-project note move implicitly.
use super::*;

struct Rewrite {
    path: String,
    before: String,
    after: String,
}
pub(crate) struct MovePlan(Vec<Rewrite>);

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
        let mut changed = false;
        for card in &mut cards {
            let visible_owner = rel.strip_prefix(".archive/").unwrap_or(&rel);
            let a = from_card(&owner, visible_owner, card).context("unreadable managed file card; move cancelled")?;
            let next = moved_file(&a.rel);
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
                    let dest = moved_file(&path);
                    (rev.clone(), path, dest)
                })
                .collect::<Vec<_>>();
            let path_moves = moved_file(&a.display_rel) != a.display_rel
                || next != a.rel
                || version_paths.iter().any(|(_, old, new)| old != new);
            if !(note_moves || path_moves) {
                continue;
            }
            ensure!(
                !cross,
                "this move would cross a project boundary with managed files; explicitly import the selected files in the destination instead"
            );
            let d = details(card, &a)?;
            d.rel = Some(next);
            d.logical = Some(moved_file(&a.display_rel));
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
