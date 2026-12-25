//! The two sides of search: the query's words in each piece, and each
//! piece's similarity in meaning.

use super::query;
use crate::embed;
use crate::index::Index;
use anyhow::Result;
use std::collections::{HashMap, HashSet};

/// A word in more than this share of the pieces says nothing (the, how, is).
const COMMON_WORD: f64 = 0.35;
/// ... and in at least this many pieces: in a small memory every word is in
/// a large share of them.
const COMMON_MIN: usize = 6;
/// What a word counts outside a title or heading.
const IN_TEXT: f64 = 0.8;

/// The share of the query's words each piece has, 0 to 1. Every word (as the
/// start of one: "refund" finds "refunds") counts the more the rarer it is;
/// one nobody has counts too: the query is about it as well. `every`: also
/// the words most pieces have.
pub fn words_in(index: &Index, query: &str, every: bool) -> Result<HashMap<i64, f64>> {
    let total = index.count("SELECT COUNT(*) FROM chunks").max(1) as f64;
    let mut st = index.db.prepare_cached("SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1")?;
    let mut with = |expr: String| -> Result<HashSet<i64>> {
        Ok(st.query_map([expr], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    };
    let mut out: HashMap<i64, f64> = HashMap::new();
    let mut all = 0.0;
    for word in query::words(query) {
        let word = crate::index::one_i(&word);
        let found = with(format!("\"{word}\"*"))?;
        if !every && found.len() >= COMMON_MIN && found.len() as f64 / total > COMMON_WORD {
            continue;
        }
        let rare = ((total + 1.0) / (found.len() + 1) as f64).ln() + 0.1;
        all += rare;
        let named = if found.is_empty() { HashSet::new() } else { with(format!("{{title heading}} : \"{word}\"*"))? };
        for piece in found {
            *out.entry(piece).or_default() += rare * if named.contains(&piece) { 1.0 } else { IN_TEXT };
        }
    }
    out.values_mut().for_each(|v| *v /= all);
    Ok(out)
}

/// Every piece's similarity in meaning to the query; the ones that still
/// wait for their vector are left out.
pub fn alike(index: &Index, query: &str) -> Result<Vec<(i64, f32)>> {
    let q = embed::ask(query);
    let mut st = index.db.prepare_cached("SELECT c.rowid, v.vec FROM chunks c JOIN vectors v ON v.key = c.key")?;
    // Borrow SQLite's row buffer until the next step: no copy of each vector.
    let mut out = Vec::new();
    let mut rows = st.query([])?;
    while let Some(row) = rows.next()? {
        let rusqlite::types::ValueRef::Blob(bytes) = row.get_ref(1)? else { continue };
        out.push((row.get(0)?, embed::similarity_le(&q, bytes)));
    }
    Ok(out)
}
