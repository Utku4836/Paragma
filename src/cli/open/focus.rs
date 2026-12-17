//! Select a short task focus from existing, project-local evidence. The
//! focus itself neither records a handoff nor asks a model for a summary.

use crate::{
    index::Index,
    kernel::{Facts, conversations::Claim},
    note::{Kind, decision_is_current},
    output::{Budget, ago, one_line},
    project::{Project, plan},
    state::{State, journal::Did},
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const RECENT: i64 = 86_400;

pub(super) struct Input<'a> {
    pub project: &'a Project,
    pub state: &'a State,
    pub facts: &'a Facts,
    pub claims: &'a BTreeMap<usize, Claim>,
    pub steps: &'a [plan::Step],
    pub questions: &'a [(usize, plan::Question)],
    pub index: &'a Index,
    pub first_open: bool,
    pub compacted: bool,
}

pub(super) fn write(b: &mut Budget, f: Input<'_>) {
    let ordered = plan::in_order(f.steps);
    let owned = ordered.iter().find(|(n, _)| f.claims.get(n).is_some_and(|c| c.conversation == f.facts.me));
    let free = ordered.iter().find(|(n, _)| !f.claims.contains_key(n));
    let failed = f.state.my_last_run().ok().flatten().filter(|r| {
        r.exit != 0 && (!r.failing.is_empty() || !r.errors.is_empty()) && f.facts.now.saturating_sub(r.at) < RECENT
    });
    if let Some((i, question)) = f.questions.first() {
        b.add(&format!("Focus · waiting for input: question {}: {}", i + 1, one_line(&question.text, 100)));
    } else if owned.is_some() && failed.is_some() {
        b.add("Focus · blocked on a check in this conversation");
    } else if f.first_open {
        b.add("Focus · starting a new project");
    } else if owned.is_some() || f.compacted {
        b.add("Focus · active work in this conversation");
    } else {
        b.add("Focus · returning to this project");
    }

    if let Some((n, step)) = owned.or(free) {
        let label = if owned.is_some() {
            "Working on"
        } else if f.questions.is_empty() {
            "Next available step"
        } else {
            "After the question"
        };
        b.add(&format!("{label}: {n}. {}", one_line(&step.text, 112)));
    } else if !ordered.is_empty() {
        b.add("No open step is currently unclaimed.");
    }
    if let Some(run) = failed.as_ref() {
        b.add(&format!(
            "Latest failing check here: {} · {}",
            if run.failing.is_empty() {
                format!("exit {}", run.exit)
            } else {
                crate::output::count(run.failing.len() as i64, "test")
            },
            ago(run.at, f.facts.now)
        ));
    } else if let Some((id, title)) = decision(&f) {
        b.add(&format!("Recent recorded decision: {id} · {}", one_line(&title, 105)));
    } else if !f.first_open && ordered.is_empty() && f.questions.is_empty() {
        b.add("No open steps, pending question or recent decision recorded.");
    }

    if let Some(path) = skill(&f) {
        b.add(&format!("Recently suggested project skill: {path:?} (pg read; verify it still fits)"));
    }
}

fn decision(f: &Input<'_>) -> Option<(String, String)> {
    for e in f.facts.journal.iter().rev().filter(|e| f.facts.now.saturating_sub(e.at) < RECENT) {
        let Did::Write { kind, id, .. } = &e.did else { continue };
        if kind != "decision" {
            continue;
        }
        let Some(row) = f.index.note_by_ref(id).ok().flatten() else { continue };
        if row.kind != Kind::Decision {
            continue;
        }
        let props = f.index.props_at(&row.path);
        if !decision_is_current(props["status"].as_str(), props["superseded_by"].is_string()) {
            continue;
        }
        if let Some(title) = props["title"].as_str().filter(|s| !s.is_empty()) {
            return Some((id.clone(), title.into()));
        }
    }
    None
}

fn skill(f: &Input<'_>) -> Option<String> {
    // Do not present a prior suggestion as a repair, or a different
    // revision as the one the hook discovered.
    for event in f.facts.said_log.iter().rev() {
        if event.conversation != f.facts.me || f.facts.now.saturating_sub(event.at) >= RECENT {
            continue;
        }
        let Some((hash, path)) = event.key.strip_prefix("project-skill:").and_then(|s| s.split_once(':')) else {
            continue;
        };
        let full = format!("{path}.md");
        let Some(text) = super::super::skill::local_skill(f.project, &full) else { continue };
        if format!("{:x}", Sha256::digest(text.as_bytes())) == hash {
            return Some(path.to_string());
        }
    }
    None
}
