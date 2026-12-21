//! Select a short task focus from existing, project-local evidence. The
//! focus itself neither records a handoff nor asks a model for a summary.

use crate::note::Note;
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
        b.add(&format!(
            "Focus · waiting for input: question {}: {} [project.md#Questions]",
            i + 1,
            one_line(&question.text, 100)
        ));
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
        b.add(&format!("{label}: {n}. {} [project.md#Steps]", one_line(&step.text, 112)));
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
    }
    match decision(&f) {
        Some(Decision::Found(d)) => {
            let title = one_line(&d.statement, 105);
            b.add(&format!("Recent recorded decision: {} · {title} [{}#Decision]", d.id, d.path));
            match d.why {
                Some(why) => {
                    b.add(&format!("Why: {} [{}#Why]", one_line(&why, 100), d.path));
                }
                None => {
                    b.add("Why: not recorded; do not infer it from the title.");
                }
            }
            if let Some(other) = d.conflict {
                b.add(&format!(
                    "Possible conflict: {} and {other} are both current on the same subject; check both before acting.",
                    d.id
                ));
            }
        }
        Some(Decision::Limited) => {
            b.add("No current decision verified in the bounded lookup; older records may exist.");
        }
        None if !f.first_open && ordered.is_empty() && f.questions.is_empty() => {
            b.add("No open steps, pending question or recent decision recorded.");
        }
        None => {}
    }

    if let Some(path) = skill(&f) {
        b.add(&format!("Project skill evidence: {path}; verify it still fits before reuse"));
    }
}

struct DecisionSource {
    id: String,
    path: String,
    statement: String,
    why: Option<String>,
    conflict: Option<String>,
}

enum Decision {
    Found(DecisionSource),
    Limited,
}

fn decision(f: &Input<'_>) -> Option<Decision> {
    // A legacy index has no section hints. Refine only the bounded set of
    // ordinary files already checked, then refill once; never walk the vault.
    for pass in 0..2 {
        let mut missing = Vec::new();
        let mut more = false;
        let found = decision_window(f, &mut missing, &mut more);
        let mut changed = false;
        if !missing.is_empty()
            && let Ok(tx) = f.index.db.unchecked_transaction()
        {
            let updated = missing.iter().try_fold(0, |sum, (path, id, stamp)| {
                tx.execute(
                    "UPDATE notes SET has_decision=0 WHERE path=?1 AND id=?2 AND mtime=?3 AND has_decision IS NULL",
                    rusqlite::params![path, id, stamp],
                )
                .map(|n| sum + n)
            });
            changed = updated.is_ok_and(|n| n > 0) && tx.commit().is_ok();
        }
        if pass == 0 && more && changed {
            continue;
        }
        return found.map(Decision::Found).or_else(|| more.then_some(Decision::Limited));
    }
    None
}

fn decision_window(f: &Input<'_>, missing: &mut Vec<(String, String, i64)>, more: &mut bool) -> Option<DecisionSource> {
    // The explicit record date, not its filesystem mtime (which changes on
    // import). Creation evidence breaks same-day ties; later edits never reorder them.
    // A future-dated imported statement is not yet this project's current decision.
    let today = f.facts.now.div_euclid(86_400) * 86_400;
    let mut st = f
        .index
        .db
        .prepare_cached(
            "SELECT id,path,COALESCE(title,''),COALESCE(json_extract(props,'$.date'),''),has_decision IS NULL,mtime FROM notes
         WHERE kind='decision' AND id IS NOT NULL AND has_decision IS NOT 0
         AND (status IS NULL OR status NOT IN ('archived','superseded','stale','draft'))
         AND json_type(props,'$.superseded_by') IS NULL
         AND COALESCE(substr(trim(json_extract(props,'$.date')),1,10),'') <= ?1
         ORDER BY json_extract(props,'$.date') DESC,length(id) DESC,id DESC LIMIT 25",
        )
        .ok()?;
    let rows = st
        .query_map([crate::output::date(today)], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, bool>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .ok()?;
    let mut created = BTreeMap::new();
    for e in &f.facts.journal {
        if let Did::Write { kind, id, what } = &e.did
            && kind == "decision"
            && what == "created"
        {
            created.entry(id.as_str()).or_insert((e.at.div_euclid(86_400) * 86_400, e.seq));
        }
    }
    let mut candidates: Vec<_> = rows.collect::<rusqlite::Result<_>>().ok()?;
    *more = candidates.len() > 24;
    candidates.truncate(24);
    candidates.retain(|(_, _, _, date, _, _)| crate::output::parse_date(date).is_none_or(|at| at <= today));
    candidates.sort_by_key(|(id, _, _, raw_date, _, _)| {
        let creation = created.get(id.as_str()).copied();
        let date = crate::output::parse_date(raw_date).or_else(|| creation.map(|(day, _)| day));
        let sequence = creation.filter(|(day, _)| Some(*day) == date).map(|(_, seq)| seq);
        std::cmp::Reverse((date, sequence, id.strip_prefix('d').and_then(|d| d.parse::<u64>().ok())))
    });
    let load = |id: &str, path: &str| {
        let raw = crate::remote::local::stable_project_indexed(f.project, path, f.index).ok()??;
        let n = Note::parse(&raw);
        (n.kind() == Kind::Decision
            && n.id() == Some(id)
            && decision_is_current(n.props.text("status"), n.props.get("superseded_by").is_some()))
        .then_some(n)
    };
    for (id, path, _, _, unknown, stamp) in &candidates {
        let Some(n) = load(id, path) else { continue };
        let Some(statement) = n.section("Decision").filter(|t| !t.is_empty()) else {
            if *unknown {
                missing.push((path.clone(), id.clone(), *stamp));
            }
            continue;
        };
        let title = n.title();
        // Read content for the selected decision and only matching subjects;
        // a 24-element shortlist does not mean 24 file opens on every start.
        let conflict = candidates
            .iter()
            .filter(|(other, _, topic, _, _, _)| other != id && !title.is_empty() && title.eq_ignore_ascii_case(topic))
            .find_map(|(other, other_path, _, _, _, _)| {
                let second = load(other, other_path)?;
                let text = second.section("Decision")?;
                (second.title().eq_ignore_ascii_case(&title) && crate::record::contradicts(&statement, &text))
                    .then(|| other.clone())
            });
        return Some(DecisionSource {
            id: id.clone(),
            path: path.clone(),
            statement,
            why: n.section("Why").filter(|s| !s.is_empty()),
            conflict,
        });
    }
    None
}

fn skill(f: &Input<'_>) -> Option<String> {
    // Do not present a prior suggestion as a repair, or a different
    // revision as the one the hook discovered.
    let receipts = crate::state::journal::skill_receipts(&f.facts.journal);
    for r in receipts
        .iter()
        .rev()
        .filter(|r| r.latest.conversation == f.facts.me && f.facts.now.saturating_sub(r.latest.at) < RECENT)
    {
        let rel = format!("{}.md", r.path);
        if !crate::project::skills::is_skill(f.project, &rel) {
            continue;
        }
        let Some(text) = super::super::skill::local_skill(f.project, &rel) else { continue };
        if format!("{:x}", Sha256::digest(text.as_bytes())) != r.revision {
            continue;
        }
        let status = if let Some((_, run)) = r.reported {
            format!("use reported; recorded command passed [event {run}]; effect of skill not independently verified")
        } else if r.opened.is_some() {
            "opened, no check linked".into()
        } else if r.suggested.is_some() {
            "shown, opening not observed".into()
        } else {
            continue;
        };
        return Some(format!("{} · {status} [event {}]", r.path, r.latest.seq));
    }
    None
}
