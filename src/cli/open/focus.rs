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
    let free = ordered.iter().find(|(n, _)| !f.claims.contains_key(n) && plan::waits_for(f.steps, *n).is_none());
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
        } else if plan::asks_first(&step.text) {
            "Ask the user before starting"
        } else if f.questions.is_empty() {
            "Next available step"
        } else {
            "After the question"
        };
        // (the first of the steps listed right below is not said twice)
        if label != "Next available step" || ordered.first().is_none_or(|(first, _)| first != n) {
            b.add(&format!("{label}: {n}. {}", one_line(&step.text, 112)));
        }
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
            // text from a page or a tool is named, not put before the agent
            // as the project's own
            let title = match d.from {
                Some(from) => format!("(from {from}; pg read {})", d.id),
                None => one_line(&d.statement, 105),
            };
            b.add(&format!("Recent recorded decision: {} · {title}", d.id));
            match d.why {
                Some(_) if d.from.is_some() => {}
                Some(why) => {
                    b.add(&format!("Why: {}", one_line(&why, 100)));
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
    statement: String,
    why: Option<String>,
    /// Where its text came from, when that is outside the project.
    from: Option<&'static str>,
    conflict: Option<String>,
}

enum Decision {
    Found(DecisionSource),
    Limited,
}

struct LegacyHint {
    path: String,
    id: String,
    stamp: i64,
    size: i64,
    present: bool,
}

fn decision(f: &Input<'_>) -> Option<Decision> {
    // Only an old index can need a second window. No source note is written.
    for pass in 0..2 {
        let mut hints = Vec::new();
        let mut more = false;
        let found = decision_window(f, &mut hints, &mut more);
        let mut excluded = false;
        if !hints.is_empty()
            && let Ok(tx) = f.index.db.unchecked_transaction()
        {
            let updated = hints.iter().try_fold(false, |removed, h| {
                tx.execute(
                    "UPDATE notes SET has_decision=?1 WHERE path=?2 AND id=?3 AND mtime=?4 AND size=?5 AND has_decision IS NULL",
                    rusqlite::params![h.present,h.path,h.id,h.stamp,h.size],
                ).map(|n| removed || (n > 0 && !h.present))
            });
            if let Ok(removed) = updated
                && tx.commit().is_ok()
            {
                excluded = removed;
            }
        }
        if pass == 0 && more && excluded {
            continue;
        }
        return found.map(Decision::Found).or_else(|| more.then_some(Decision::Limited));
    }
    None
}

fn decision_window(f: &Input<'_>, hints: &mut Vec<LegacyHint>, more: &mut bool) -> Option<DecisionSource> {
    // The explicit record date, not its filesystem mtime (which changes on
    // import). Creation evidence breaks same-day ties; later edits never reorder them.
    // A future-dated imported statement is not yet this project's current decision.
    let today = f.facts.now.div_euclid(86_400) * 86_400;
    let mut st = f
        .index
        .db
        .prepare_cached(
            "SELECT id,path,COALESCE(title,''),COALESCE(json_extract(props,'$.date'),''),has_decision IS NULL,mtime,size FROM notes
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
                r.get::<_, i64>(6)?,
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
    candidates.retain(|(_, _, _, date, _, _, _)| crate::output::parse_date(date).is_none_or(|at| at <= today));
    candidates.sort_by_key(|(id, _, _, raw_date, _, _, _)| {
        let creation = created.get(id.as_str()).copied();
        let date = crate::output::parse_date(raw_date).or_else(|| creation.map(|(day, _)| day));
        let sequence = creation.filter(|(day, _)| Some(*day) == date).map(|(_, seq)| seq);
        std::cmp::Reverse((date, sequence, id.strip_prefix('d').and_then(|d| d.parse::<u64>().ok())))
    });
    let mut selected: Option<DecisionSource> = None;
    let mut subject = String::new();
    for (id, path, topic, _, unknown, stamp, size) in &candidates {
        let relevant = selected.as_ref().is_none_or(|d| {
            d.conflict.is_none() && d.id != *id && !subject.is_empty() && subject.eq_ignore_ascii_case(topic)
        });
        // A legacy window can hide a conflict *below* its first valid source.
        // Classify that bounded window once, including unrelated subjects.
        // In a current index, only the winner and matching subjects are read.
        let learn = *more && *unknown;
        if !(relevant || learn) {
            continue;
        }
        let Some(raw) = crate::project::snapshot::text(f.project, path, f.index).ok().flatten() else {
            continue;
        };
        let n = Note::parse(&raw);
        if n.kind() != Kind::Decision
            || n.id() != Some(id.as_str())
            || !decision_is_current(n.props.text("status"), n.props.get("superseded_by").is_some())
        {
            continue;
        }
        let statement = n.section("Decision").filter(|s| !s.is_empty());
        if learn && raw.len() as i64 == *size {
            hints.push(LegacyHint {
                path: path.clone(),
                id: id.clone(),
                stamp: *stamp,
                size: *size,
                present: statement.is_some(),
            });
        }
        if !relevant {
            continue;
        }
        let Some(statement) = statement else {
            continue;
        };
        if let Some(d) = &mut selected {
            if n.title().eq_ignore_ascii_case(&subject) && crate::record::contradicts(&d.statement, &statement) {
                d.conflict = Some(id.clone());
            }
        } else {
            subject = n.title();
            selected = Some(DecisionSource {
                id: id.clone(),
                statement,
                why: n.section("Why").filter(|s| !s.is_empty()),
                from: n.props.text("from").filter(|f| crate::record::outside(f)).and_then(crate::record::known_source),
                conflict: None,
            });
        }
    }
    selected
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
