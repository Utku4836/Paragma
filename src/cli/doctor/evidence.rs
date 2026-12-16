//! Additional local, read-only evidence for PG_EXPLAIN=1 pg doctor
//! --experts. Keep all estimates out of normal output and write gates.

use super::{Context, Index, Result};
use crate::kernel::adapt::{beta, review, wilson};
use crate::note::{Kind, Note};
use crate::project::Project;
use crate::record::related::Detector;
use crate::state::State;
use std::collections::{HashMap, HashSet};

fn estimate(what: &str, yes: usize, n: usize) {
    let (low, high) = wilson(yes, n);
    eprintln!("explain: {what} {yes}/{n}; Beta mean {:.3}, Wilson 95% [{low:.3}, {high:.3}]", beta(yes, n));
}

fn record_id(id: &str) -> bool {
    id.len() > 1
        && id.len() <= 21
        && matches!(id.as_bytes()[0], b'n' | b'd' | b'e')
        && id[1..].bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn report(
    cx: &Context,
    project: &Project,
    state: &State,
    now: i64,
    usage: &HashMap<String, (usize, usize)>,
) -> Result<()> {
    for kind in ["outdated", "recipes", "tidy"] {
        if let Some(&(n, yes)) = usage.get(kind) {
            estimate(&format!("{kind} acted on (8 weeks of hints, 2 weeks of actions)"), yes, n);
        }
    }
    let checks = state.confirmations(now - 2 * 365 * 86_400)?;
    let index = Index::open(project)?;
    let mut drift = crate::code::stale::Staleness::new(&cx.home, project);
    let mut buckets = [(0, 0); 2];
    let mut reviews = Vec::new();
    let mut linked = HashSet::new();
    for kind in [Kind::Decision, Kind::Error, Kind::Note] {
        for n in index.notes_of(kind)? {
            if !record_id(&n.id) || n.props["status"].as_str().unwrap_or("active") != "active" {
                continue;
            }
            if kind == Kind::Error
                && let Some(others) = n.props["related"].as_array()
            {
                for other in others.iter().filter_map(|v| v.as_str()) {
                    linked.insert((n.id.clone(), other.to_string()));
                }
            }
            let times = checks.get(&n.id).map(Vec::as_slice).unwrap_or(&[]);
            let (at, r) = review(now, n.changed, times);
            // Estimate the share with observed drift in each cohort, not
            // whether any individual record is wrong. No code = unknown.
            if let Some(d) = drift.drift(&n.props)? {
                let (yes, n) = &mut buckets[usize::from(at <= now)];
                *yes += usize::from(!d.is_empty());
                *n += 1;
            }
            reviews.push((at, n.id, r));
        }
    }
    for (label, (yes, n)) in ["not due", "due"].into_iter().zip(buckets) {
        if n > 0 {
            estimate(&format!("observed code drift ({label})"), yes, n);
        }
    }
    reviews.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (at, id, r) in reviews.into_iter().take(5) {
        eprintln!("explain: review {id} by {} (FSRS proxy R={r:.3}, not a validity score)", crate::output::date(at));
    }
    // A short error is one chunk; a long one's Symptom is its own chunk.
    // Skip attached files, drafts and archives. Don't print the messages,
    // stack traces, code or any user-entered labels.
    let mut st = index.db.prepare(
        "SELECT n.id, c.heading, c.text FROM chunks c JOIN notes n ON c.path=n.path
         WHERE c.kind='error' AND n.status='active' AND n.id IS NOT NULL
           AND (c.heading='' OR lower(c.heading)='symptom') ORDER BY n.id,n.path,c.rowid",
    )?;
    let mut rows = st.query([])?;
    let mut detector = Detector::default();
    let mut printed = 0;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        if !record_id(&id) || !id.starts_with('e') {
            continue;
        }
        let text: String = row.get(2)?;
        let symptom = if row.get::<_, String>(1)?.is_empty() {
            let Some(msg) = Note::parse(&text).section("Symptom") else { continue };
            msg
        } else {
            text
        };
        if let Some((other, score)) = detector.observe(&id, &symptom, &linked) {
            eprintln!("explain: possibly related {other} {id} (word Jaccard {score:.3}; not merged)");
            printed += 1;
            if printed == 5 {
                break;
            }
        }
    }
    Ok(())
}
