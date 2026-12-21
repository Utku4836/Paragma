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
                return Err(fail(NOT_FOUND, "User memory is local; use the explicit --user scope"));
            }
            let text = crate::project::files::read_text(&file)?;
            println!("[skill] {}", found[0].path);
            super::read::read_by_path(project, &found[0].path);
            note_opened(project, &found[0].path, &text);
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
    source: Option<(String, String)>,
    statusless: bool,
}

impl ErrorHint {
    /// A skill not named in this conversation yet (that there is none for an
    /// error is no news about it).
    pub(super) fn is_new(&self, shown: &std::collections::HashSet<String>) -> bool {
        self.source.is_some() && !shown.contains(&self.key)
    }

    pub(super) fn deliver(&self, state: &crate::state::State, budget: &mut crate::output::Budget) -> Result<bool> {
        if budget.fits(&self.text) && state.say_once(&self.key)? {
            let rendered = budget.add(&self.text);
            if rendered && let Some((path, revision)) = &self.source {
                let what = if self.statusless { "skill-advisory" } else { "skill-suggested" };
                let _ = observe(state, what, path, revision);
            }
            return Ok(rendered);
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
#[cfg(test)] // Historical exact-title advisory; v1 leaves statusless output unclaimed.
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
            source: Some((stem.to_string(), format!("{revision:x}"))),
            statusless: exact_title.is_some(),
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
        source: None,
        statusless: false,
    })
}

/// Read only bounded regular files in this project's own skill folder.
/// A symlink anywhere below the project is not an automatic suggestion.
pub(super) fn local_skill(project: &crate::project::Project, rel: &str) -> Option<String> {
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

/// Prefer a current explicit association over a search suggestion. Neither
/// route edits or creates a procedure.
pub(super) fn existing_for_record(
    project: &crate::project::Project,
    index: &crate::index::Index,
    id: &str,
    symptom: &str,
) -> Option<String> {
    for item in crate::project::skills::list(project) {
        let Some(text) = local_skill(project, &format!("{}.md", item.path)) else { continue };
        let note = crate::note::Note::parse(&text);
        if note.props.text("superseded_by").is_none()
            && !matches!(note.props.text("status"), Some("superseded" | "archived" | "draft"))
            && crate::kernel::errors::cited(&text).iter().any(|source| source == id)
        {
            return Some(item.path);
        }
    }
    for_error(index, project, symptom)?.source.map(|(path, _)| path)
}

fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn observe(state: &crate::state::State, action: &str, path: &str, revision: &str) -> Result<()> {
    state.record(crate::state::journal::Did::Other {
        action: action.into(),
        target: path.into(),
        detail: revision.into(),
    })
}

/// Log what pg actually showed, without guessing whether the agent read a
/// file by some other means or followed the procedure.
pub(super) fn note_opened(project: &crate::project::Project, rel: &str, exact: &str) {
    if !crate::project::skills::is_skill(project, rel) {
        return;
    }
    let path = rel.trim_end_matches(".md");
    let hash = digest(exact);
    if let Ok(state) = crate::state::State::open(project)
        && (state.say_once(&format!("skill-opened:{hash}:{path}")).unwrap_or(false)
            || !state.observed_skill_open(path, &hash).unwrap_or(true))
    {
        let _ = observe(&state, "skill-opened", path, &hash);
    }
}

/// The caller reports use. Paragma checks the exact prior opening and
/// revision, and saves a link to the command's own reported result.
pub(super) struct ClaimedUse {
    path: String,
    revision: String,
}

impl ClaimedUse {
    pub(super) fn begin(cx: &Context, path: &str) -> Result<Self> {
        let project =
            cx.project.as_ref().ok_or_else(|| super::fail(super::USAGE, "skill checks need a linked project"))?;
        let path = path.trim_end_matches(".md").replace('\\', "/");
        if !crate::project::skills::is_skill(project, &path) {
            return Err(super::fail(super::USAGE, "give the full skill path inside the linked project"));
        }
        let exact = local_skill(project, &format!("{path}.md"))
            .ok_or_else(|| super::fail(super::NOT_FOUND, "project skill not found"))?;
        let note = crate::note::Note::parse(&exact);
        if note.props.text("superseded_by").is_some()
            || matches!(note.props.text("status"), Some("superseded" | "archived" | "draft"))
        {
            return Err(super::fail(super::USAGE, "that skill revision is not current"));
        }
        let revision = digest(&exact);
        let state = crate::state::State::open(project)?;
        if !state.observed_skill_open(&path, &revision)? {
            return Err(super::fail(
                super::USAGE,
                "open the current skill in this conversation before recording its use",
            ));
        }
        Ok(Self { path, revision })
    }

    pub(super) fn current(&self, project: &crate::project::Project) -> bool {
        local_skill(project, &format!("{}.md", self.path)).is_some_and(|text| digest(&text) == self.revision)
    }

    pub(super) fn report(&self, state: &crate::state::State, run_event: i64) -> Result<()> {
        observe(state, "skill-use-reported", &self.path, &format!("{}:{run_event}", self.revision))
    }
}
