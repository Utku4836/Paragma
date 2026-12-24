//! Perception: the thin shell around the kernel. It reads what the kernel
//! decides from (the event log, the runs, what was already said) and does
//! nothing else; the kernel decides, the command prints.

use crate::kernel::Facts;
use crate::output::now;
use crate::project::Project;
use crate::state::{State, conversation};
use anyhow::Result;

/// How far back the log is read: a conversation quiet longer than this is
/// not news any more.
const LOOK_BACK: i64 = 14 * 86_400;
/// Runs read for what works here.
const RUNS: usize = 300;

/// What the three experts add to a command's own answer, as lines: the
/// callers a code change left as they were (looked at in the background
/// after an earlier command, cli/look.rs), notes from the other
/// conversations not said to this one yet, and what this conversation's
/// own work calls for (a plan, a handoff); remembered as said. Cheap: the
/// log of the last day and the project note.
pub fn news(project: &Project, state: &State) -> Result<Vec<String>> {
    let mut lines: Vec<String> = super::look::pending(state);
    lines.extend(others(project, state)?);
    Ok(lines)
}

/// What any command adds after its own lines (none when the project's
/// state cannot be read: the command's answer stands).
pub fn tail(project: &Project) -> Vec<String> {
    State::open(project).and_then(|s| news(project, &s)).unwrap_or_default()
}

fn others(project: &Project, state: &State) -> Result<Vec<String>> {
    let now = now();
    let f = Facts {
        now,
        me: conversation::key().to_string(),
        journal: state.journal(now - crate::kernel::conversations::NEWS)?,
        folders: state.folders(now - LOOK_BACK)?,
        said: state.said()?,
        steps: open_steps(project),
        limits: crate::limits::of(conversation::key(), now),
        ..Facts::default()
    };
    // where the kept files came from, only when documents were read lately
    let mut f = f;
    if f.journal.iter().any(|e| matches!(e.did, crate::state::journal::Did::ReadFile { .. })) {
        f.kept = kept_sources(project);
    }
    let hints = crate::kernel::news_hints(&f, 200);
    state.say(&hints.iter().map(|h| h.key.clone()).collect::<Vec<_>>())?;
    Ok(hints.into_iter().map(|h| h.text).collect())
}

/// Where the files kept with this project's notes came from.
fn kept_sources(project: &Project) -> Vec<String> {
    let parent = project.dir.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    crate::project::scan::all_notes(&parent)
        .into_iter()
        .filter(|(rel, _)| rel.split('/').next() == Some(project.name.as_str()))
        .flat_map(|(_, text)| crate::project::attach::cards(&crate::note::Note::parse(&text)))
        .map(|c| crate::kernel::conversations::same_path(&c.source))
        .collect()
}

/// The plan's open steps: number and text.
fn open_steps(project: &Project) -> Vec<(usize, String)> {
    let note = crate::project::files::read_text(&project.note_file(crate::project::plan::FILE))
        .map(|t| crate::note::Note::parse(&t))
        .unwrap_or_default();
    crate::project::plan::steps(&note)
        .into_iter()
        .enumerate()
        .filter(|(_, s)| s.open())
        .map(|(i, s)| (i + 1, s.text))
        .collect()
}

pub fn facts(project: &Project, state: &State, compacted: bool) -> Result<Facts> {
    let now = now();
    crate::output::mark("perceive: start");
    let found = super::sleep::found(state);
    let note = crate::project::files::read_text(&project.note_file(crate::project::plan::FILE))
        .map(|t| crate::note::Note::parse(&t))
        .unwrap_or_default();
    let steps: Vec<(usize, String)> = crate::project::plan::steps(&note)
        .into_iter()
        .enumerate()
        .filter(|(_, s)| s.open())
        .map(|(i, s)| (i + 1, s.text))
        .collect();
    // what the index knows of the notes: drafts, archived ones
    let mut dues: Vec<(String, String, String)> = Vec::new();
    let (drafts, archived) = match crate::index::Index::open(project) {
        Ok(index) => {
            for kind in [crate::note::Kind::Note, crate::note::Kind::Decision, crate::note::Kind::Error] {
                for n in index.notes_with_literal(kind, "due").unwrap_or_default() {
                    if let Some(d) = n.props.get("due").and_then(|v| v.as_str()) {
                        let title = n.props.get("title").and_then(|v| v.as_str()).unwrap_or(&n.path).to_string();
                        dues.push((n.id.clone(), title, d.to_string()));
                    }
                }
            }
            let drafts = index
                .notes_with_literal(crate::note::Kind::Error, "draft")
                .unwrap_or_default()
                .into_iter()
                .filter(|n| n.props.get("status").and_then(|s| s.as_str()) == Some("draft"))
                .map(|n| {
                    let seen = n.props.get("last_seen").and_then(|s| s.as_str()).and_then(crate::output::parse_date);
                    (n.id, seen.unwrap_or(n.changed))
                })
                .collect();
            (drafts, index.archived().unwrap_or_default())
        }
        Err(_) => (Vec::new(), Vec::new()),
    };
    let facts = Facts {
        now,
        me: conversation::key().to_string(),
        journal: state.journal(now - LOOK_BACK)?,
        runs: state.runs(None, RUNS)?,
        folders: state.folders(now - LOOK_BACK)?,
        compacted,
        said: state.said()?,
        outdated: found.outdated,
        tidy: found.tidy,
        said_log: state.said_log(now - LOOK_BACK * 4)?,
        steps,
        drafts,
        archived,
        reads: state.reads(now - LOOK_BACK)?,
        dues,
        kept: Vec::new(),
        limits: crate::limits::of(conversation::key(), now),
    };
    crate::output::mark("perceive: done");
    Ok(facts)
}
