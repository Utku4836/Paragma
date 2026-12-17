//! pg skill: the instructions for agents. Without a name, Paragma's core
//! (what pg setup writes), its skills and the project's own skills; with a
//! name, that skill: Paragma's (coding, projects, knowledge, maintenance, repair) or one of the
//! project's (`<project>-skills/`, by its name or path).

use super::{Context, NOT_FOUND, fail};
use crate::skills;
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {
    /// coding, projects, knowledge, maintenance or repair; or one of the project's own skills (its name or path)
    name: Option<String>,
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    skills::write_copies(&cx.home)?;
    let Some(name) = a.name else {
        print!("{}", skills::CORE);
        let dir = cx.home.root.join("skills").to_string_lossy().replace('\\', "/");
        println!("\nParagma's skills (copies in {dir}/paragma-<name>/SKILL.md):");
        for (name, text) in skills::SKILLS {
            let about = text.lines().find_map(|l| l.strip_prefix("description: ")).unwrap_or("");
            println!("  pg skill {name}  {about}");
        }
        if let Some(project) = &cx.project {
            let own = crate::project::skills::list(project);
            println!(
                "\n{}'s own skills ({}, in {}/):",
                project.name,
                own.len(),
                crate::project::skills::folder(project)
            );
            if own.is_empty() {
                println!(
                    "  none yet: a lesson worth keeping (an error that comes back, the way this project must be done): pg write {}/<topic>/<name> \"...\"",
                    crate::project::skills::folder(project)
                );
            }
            for s in own {
                println!("  {}  {}", s.path, crate::output::one_line(&s.about, 80));
            }
        }
        return Ok(());
    };
    if let Some((_, text)) = skills::SKILLS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name.trim())) {
        // without the front matter: that is for agents' skill folders
        let body = text.split_once("\n---\n").map(|(_, b)| b).unwrap_or(text);
        print!("{}", body.trim_start());
        return Ok(());
    }
    let own = cx.project.as_ref().map(|p| (p, crate::project::skills::named(p, &name)));
    match own {
        Some((project, found)) if found.len() == 1 => {
            let file = project.dir.join(format!("{}.md", found[0].path));
            if crate::project::personal::ProjectBoundary::new(&cx.home.root).excludes(&file) {
                return Err(fail(NOT_FOUND, "Personal Brain storage is local; use pg personal instead"));
            }
            let text = crate::project::files::read_text(&file)?;
            println!("[skill] {}", found[0].path);
            super::read::read_by_path(project, &found[0].path);
            print!("{}", text.trim_start());
            if !text.ends_with('\n') {
                println!();
            }
            Ok(())
        }
        Some((_, found)) if found.len() > 1 => {
            let paths: Vec<&str> = found.iter().map(|s| s.path.as_str()).collect();
            Err(fail(NOT_FOUND, format!("{} skills named {name:?}: {} (give its path)", found.len(), paths.join(", "))))
        }
        _ => {
            let names: Vec<&str> = skills::SKILLS.iter().map(|(n, _)| *n).collect();
            Err(fail(
                NOT_FOUND,
                format!("no skill {name:?} (Paragma's: {}; the project's: pg skill)", names.join(", ")),
            ))
        }
    }
}

/// A bounded, local-only suggestion shared by both run entry points.
/// The note is an instruction for the agent to inspect, not an action for
/// pg to execute. The key identifies the exact source revision.
pub(super) struct ErrorHint {
    key: String,
    text: String,
}

impl ErrorHint {
    pub(super) fn is_new(&self, shown: &std::collections::HashSet<String>) -> bool {
        !shown.contains(&self.key)
    }

    pub(super) fn deliver(&self, state: &crate::state::State, budget: &mut crate::output::Budget) -> Result<bool> {
        if budget.fits(&self.text) && state.say_once(&self.key)? {
            return Ok(budget.add(&self.text));
        }
        Ok(false)
    }
}

pub(super) fn for_error(
    index: &crate::index::Index,
    project: &crate::project::Project,
    line: &str,
) -> Option<ErrorHint> {
    matching_skill(index, project, line, None)
}

/// A statusless hook is evidence only of text. Require the procedure to
/// name that diagnostic exactly rather than trusting a near search hit.
pub(super) fn for_statusless_diagnostic(
    index: &crate::index::Index,
    project: &crate::project::Project,
    message: &str,
) -> Option<ErrorHint> {
    matching_skill(index, project, message, Some(message))
}

fn matching_skill(
    index: &crate::index::Index,
    project: &crate::project::Project,
    line: &str,
    exact_title: Option<&str>,
) -> Option<ErrorHint> {
    use sha2::{Digest, Sha256};
    let words = crate::search::query::words(line);
    if words.is_empty() {
        return None;
    }
    let folder = crate::project::skills::folder(project);
    // "/" and "0" are adjacent ASCII characters. Bounding the path prefix
    // uses the existing notes primary key and avoids vector work when the
    // project has no indexed skills.
    let has_skills = index
        .db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE path >= ?1 AND path < ?2)",
            [format!("{folder}/"), format!("{folder}0")],
            |row| row.get::<_, bool>(0),
        )
        .ok()?;
    let hits = if has_skills { crate::search::find(index, line).ok()? } else { Vec::new() };
    // Semantic closeness by itself is not enough to recommend an action.
    // Keep the same top-three cutoff as the original CLI.
    for hit in hits.into_iter().take(3) {
        if !crate::project::skills::is_skill(project, &hit.path) {
            continue;
        }
        let Some(stem) = hit.path.strip_suffix(".md") else { continue };
        let Some(text) = local_skill(project, &hit.path) else { continue };
        let note = crate::note::Note::parse(&text);
        if note.props.text("superseded_by").is_some()
            || matches!(note.props.text("status"), Some("superseded" | "archived" | "draft"))
        {
            continue;
        }
        if crate::search::query::words(&hit.text).iter().filter(|w| words.contains(w)).count() < 2
            || crate::search::query::words(&text).iter().filter(|w| words.contains(w)).count() < 2
        {
            continue;
        }
        if let Some(title) = exact_title {
            let heading =
                note.body.lines().find(|line| !line.trim().is_empty()).and_then(|line| line.strip_prefix("# "));
            if !heading.is_some_and(|heading| heading.trim_end().eq_ignore_ascii_case(title)) {
                continue;
            }
        }
        let revision = Sha256::digest(text.as_bytes());
        // Give an exact target without constructing a shell command from
        // a user-controlled filename. The agent can pass it as an argument.
        let quoted = serde_json::to_string(stem).ok()?;
        let (masked, found) = crate::record::secrets::mask(&quoted);
        if !found.is_empty() || masked != quoted {
            continue;
        }
        return Some(ErrorHint {
            key: format!("project-skill:{revision:x}:{stem}"),
            text: format!(
                "  project skill: {quoted} (open with pg read or pg_read; if applicable, follow it and rerun the failing check)"
            ),
        });
    }
    if exact_title.is_some() {
        return None; // never turn ambiguous output into an unmet-skill report
    }
    let sig = crate::record::signature::normalize(line);
    Some(ErrorHint {
        key: format!("project-skill-miss:{:x}", Sha256::digest(sig.as_bytes())),
        text: "  no matching project skill for this error".into(),
    })
}

/// Read only bounded regular files in this project's own skill folder.
/// A symlink anywhere below the project is not an automatic suggestion.
fn local_skill(project: &crate::project::Project, rel: &str) -> Option<String> {
    use std::io::Read;
    use std::path::{Component, Path};
    const MAX_BYTES: u64 = 64 * 1024;
    if rel.len() > 200 || rel.chars().any(char::is_control) {
        return None;
    }
    let mut path = project.dir.clone();
    for part in Path::new(rel).components() {
        let Component::Normal(name) = part else { return None };
        path.push(name);
        if std::fs::symlink_metadata(&path).ok()?.file_type().is_symlink() {
            return None;
        }
    }
    let before = std::fs::symlink_metadata(&path).ok()?;
    if !before.is_file() || before.len() > MAX_BYTES {
        return None;
    }
    let f = std::fs::File::open(path).ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let mut text = String::new();
    f.take(MAX_BYTES + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= MAX_BYTES).then_some(text)
}
