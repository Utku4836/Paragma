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

/// The closest records in force, at most `max`, without the ones in `told`.
pub fn on(index: &Index, message: &str, told: &HashSet<String>, max: usize) -> Result<Vec<Bearing>> {
    let found = near(index, message, max + told.len(), SPEAK)?;
    // one told before still says what the message is about
    let best = found.first().map_or(0.0, |b| b.close);
    Ok(found.into_iter().filter(|b| b.close >= best - NEXT && !told.contains(&b.id)).take(max).collect())
}

fn near(index: &Index, message: &str, max: usize, least: f32) -> Result<Vec<Bearing>> {
    let mut alike = rank::alike(index, message)?;
    alike.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if std::env::var_os("PG_EXPLAIN").is_some() {
        let mut name = index.db.prepare("SELECT ref, kind FROM chunks WHERE rowid = ?1")?;
        for (row, close) in alike.iter().take(LOOKED_AT) {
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
    for (piece, close) in alike.into_iter().take(LOOKED_AT) {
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
        out.push(found);
    }
    Ok(out)
}

/// The closest records in force whatever their distance, for the advisor to
/// weigh: at most `max`, also those told before (they may be the answer).
pub fn pool(index: &Index, message: &str, max: usize) -> Result<Vec<Bearing>> {
    near(index, message, max, f32::MIN)
}

/// Characters of a note looked at as one part.
const PART: usize = 260;
/// Parts of a long note read for meaning.
const PARTS: usize = 8;

/// The part of a long text a message is about: whole lines and sentences,
/// the closest in meaning. A short text is given as it is.
pub fn part_about(text: &str, message: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for sentence in text.split_inclusive(['\n']).flat_map(|l| l.split_inclusive(". ")) {
        match parts.last_mut() {
            Some(p) if p.chars().count() + sentence.chars().count() <= PART => p.push_str(sentence),
            _ => parts.push(sentence.to_string()),
        }
    }
    parts.retain(|p| p.chars().any(char::is_alphanumeric));
    if parts.len() < 2 {
        return text.to_string();
    }
    let asked = crate::embed::ask(message);
    let closest = parts
        .iter()
        .take(PARTS)
        .enumerate()
        .map(|(i, p)| (i, crate::embed::similarity(&asked, &crate::embed::ask(p))))
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
    match closest {
        Some((i, _)) if i > 0 => format!("... {}", parts[i].trim()),
        _ => text.to_string(),
    }
}
