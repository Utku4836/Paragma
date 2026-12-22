//! What memory holds that bears on a message the user just sent. Nobody
//! asked for it, so it is given only when it is close: silence costs
//! nothing, a wrong note costs attention.

use super::{RecordStatus, rank};
use crate::index::Index;
use crate::note::Kind;
use anyhow::Result;
use std::collections::HashSet;

/// A note this close to the message is worth giving unasked. Measured on
/// 100 messages: greetings, "go on" and talk about other things stay below.
const SPEAK: f32 = 0.42;
/// A second note must be nearly as close as the first.
const NEXT: f32 = 0.08;
/// What a rule gets on top: it is short and says what to do, so it matters
/// more than the talk around it (right note for 43 of 60 messages, not 38).
const RULE: f32 = 0.06;
/// Others this near the first are named, not given. On 60 messages the
/// right note was given for 43 and given or named for 50; a second model
/// picking perfectly among the first twelve would have reached 55, for a
/// key and every message sent out.
const NAMED: f32 = 0.16;
/// Pieces looked at: several can be of one note.
const LOOKED_AT: usize = 40;

pub struct Bearing {
    pub id: String,
    pub path: String,
    pub kind: Kind,
    pub heading: String,
    pub text: String,
    /// How close to the message, 0 to 1.
    pub close: f32,
}

/// The closest records in force, at most `max`, without the ones in `told`;
/// then up to `named` more that are near the message too.
pub fn on(
    index: &Index,
    message: &str,
    told: &HashSet<String>,
    max: usize,
    named: usize,
) -> Result<(Vec<Bearing>, Vec<Bearing>)> {
    let mut alike = rank::alike(index, message)?;
    let rules: HashSet<i64> = index
        .db
        .prepare_cached("SELECT rowid FROM chunks WHERE kind = 'rule'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    alike.iter_mut().filter(|p| rules.contains(&p.0)).for_each(|p| p.1 += RULE);
    alike.retain(|p| p.1 >= SPEAK - NAMED);
    alike.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut st = index.db.prepare_cached(&format!(
        "SELECT c.path, c.ref, c.kind, c.heading, c.text, {}
         FROM chunks c JOIN notes n ON n.path = c.path WHERE c.rowid = ?1",
        super::INDEX_STATUS
    ))?;
    let mut out: Vec<Bearing> = Vec::new();
    let mut others: Vec<Bearing> = Vec::new();
    let mut best = None;
    for (piece, close) in alike.into_iter().take(LOOKED_AT) {
        // the first has to be close enough to speak at all
        if best.map_or(close < SPEAK, |b| close < b - NAMED) || others.len() == named && out.len() == max {
            break;
        }
        let gives = out.len() < max && close >= SPEAK && best.is_none_or(|b| close >= b - NEXT);
        if !gives && (named == 0 || others.len() == named) {
            break;
        }
        let (found, status) = st.query_row([piece], |r| {
            Ok((
                Bearing {
                    path: r.get(0)?,
                    id: r.get(1)?,
                    kind: Kind::parse(&r.get::<_, String>(2)?),
                    heading: r.get(3)?,
                    text: r.get(4)?,
                    close,
                },
                RecordStatus::from_props(r.get::<_, Option<String>>(5)?.as_deref().unwrap_or("")),
            ))
        })?;
        // the project note is in the brief already
        if found.kind == Kind::Project || !status.is_current() || out.iter().chain(&others).any(|b| b.id == found.id) {
            continue;
        }
        // one told before still says what the message is about
        best.get_or_insert(close);
        if !told.contains(&found.id) {
            if gives { &mut out } else { &mut others }.push(found);
        }
    }
    // nothing given: nothing to say
    if out.is_empty() {
        others.clear();
    }
    Ok((out, others))
}
