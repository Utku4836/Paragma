//! What memory holds that bears on a message the user just sent. Nobody
//! asked for it, so it is given only when it is close: silence costs
//! nothing, a wrong note costs attention.

use super::{RecordStatus, rank};
use crate::index::Index;
use crate::note::Kind;
use anyhow::Result;
use std::collections::{HashMap, HashSet};

/// A note this close to the message is worth giving unasked. Measured on
/// 100 messages: greetings, "go on" and talk about other things stay below.
const SPEAK: f32 = 0.42;
/// The next ones must be nearly as close as the first. Measured on 259 real
/// messages with the two before it: three notes this near brought the right
/// one to 71 of 155, two within 0.08 to 67, and no more messages a wrong one.
const NEXT: f32 = 0.10;
/// So much closer a note of some other project has to be.
const ELSEWHERE: f32 = 0.08;

pub struct Bearing {
    pub id: String,
    pub path: String,
    pub kind: Kind,
    pub heading: String,
    pub text: String,
    /// How close to the message, 0 to 1.
    pub close: f32,
}

/// The closest records in force, at most `max`, without the ones in `told`.
pub fn on(index: &Index, message: &str, told: &HashSet<String>, max: usize) -> Result<Vec<Bearing>> {
    let found = near(index, by_record(index, rank::alike(index, message)?)?, max + told.len(), SPEAK, false)?;
    // one told before still says what the message is about
    let best = found.first().map_or(0.0, |b| b.close);
    Ok(found.into_iter().filter(|b| b.close >= best - NEXT && !told.contains(&b.id)).take(max).collect())
}

/// Each record once, by its closest piece, as close as its two closest
/// pieces are on average: in a long note one of many pieces is near almost
/// any message, two seldom are.
fn by_record(index: &Index, alike: Vec<(i64, f32)>) -> Result<Vec<(i64, f32)>> {
    let mut st = index.db.prepare_cached("SELECT rowid, ref FROM chunks WHERE asks_for IS NULL")?;
    let mut of: HashMap<i64, String> =
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    // record -> its closest piece, how close, and the next one
    let mut two: HashMap<String, (i64, f32, Option<f32>)> = HashMap::new();
    for (piece, close) in alike {
        let Some(id) = of.remove(&piece) else { continue };
        two.entry(id)
            .and_modify(|(best, first, second)| {
                if close > *first {
                    *second = Some(*first);
                    (*best, *first) = (piece, close);
                } else if second.is_none_or(|s| close > s) {
                    *second = Some(close);
                }
            })
            .or_insert((piece, close, None));
    }
    Ok(two.into_values().map(|(piece, first, second)| (piece, second.map_or(first, |s| (first + s) / 2.0))).collect())
}

/// The closest of `alike` (piece, how close) as records in force. `raw`:
/// also decisions kept as somebody's raw words.
/// The one record in force closest to a message, when it is closer than one
/// has to be in the project at work: this project was not named.
pub fn clear(index: &Index, message: &str) -> Result<Option<Bearing>> {
    Ok(near(index, by_record(index, rank::alike(index, message)?)?, 1, SPEAK + ELSEWHERE, false)?.pop())
}

fn near(index: &Index, mut alike: Vec<(i64, f32)>, max: usize, least: f32, raw: bool) -> Result<Vec<Bearing>> {
    alike.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if std::env::var_os("PG_EXPLAIN").is_some() {
        let mut name = index.db.prepare("SELECT ref, kind FROM chunks WHERE rowid = ?1")?;
        for (row, close) in &alike {
            let (id, kind): (String, String) = name.query_row([row], |r| Ok((r.get(0)?, r.get(1)?)))?;
            eprintln!("explain: near {kind} {id} {close:.3}");
        }
    }
    let mut st = index.db.prepare_cached(&format!(
        "SELECT c.path, c.ref, c.kind, c.heading, c.text, {}
         FROM chunks c JOIN notes n ON n.path = c.path WHERE c.rowid = ?1",
        super::INDEX_STATUS
    ))?;
    let mut out: Vec<Bearing> = Vec::new();
    for (piece, close) in alike {
        if out.len() == max || close < least {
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
        if found.kind == Kind::Project || !status.is_current() || out.iter().any(|b| b.id == found.id) {
            continue;
        }
        if !raw && found.kind == Kind::Decision && raw_words(&found.text) {
            continue;
        }
        out.push(found);
    }
    Ok(out)
}

/// The closest records in force whatever their distance, for the advisor to
/// weigh: at most `max`, also those told before (they may be the answer).
pub fn pool(index: &Index, message: &str, max: usize) -> Result<Vec<Bearing>> {
    near(index, rank::alike(index, message)?, max, f32::MIN, true)
}

/// Whether a decision is what somebody typed and not a statement of what was
/// decided, by its form alone: it begins in lower case or with a quote, has
/// no full stop at its end and no "subject:" at its start. Such a one is near
/// many messages and tells little; a search still finds it.
fn raw_words(text: &str) -> bool {
    crate::note::Note::parse(text).section("Decision").is_some_and(|said| as_typed(&said))
}

/// The same of the words alone.
pub fn as_typed(said: &str) -> bool {
    const SUBJECT: usize = 60;
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    said.starts_with(|c: char| c.is_lowercase() || matches!(c, '"' | '\'' | '\u{201c}' | '\u{2018}'))
        && !said.ends_with('.')
        && !said.chars().take(SUBJECT).any(|c| c == ':')
}
