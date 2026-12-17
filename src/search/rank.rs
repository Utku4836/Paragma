//! The two rankings hybrid search merges: by words (BM25) and by meaning
//! (vector similarity).

use super::{glossary, query};
use crate::embed;
use crate::index::Index;
use anyhow::Result;

/// Candidates each ranking contributes.
pub const CANDIDATES: usize = 100;
/// A word in more than this share of the pieces says nothing (the, how, is).
const COMMON_WORD: f64 = 0.35;
/// ... and in at least this many pieces.
const COMMON_MIN: i64 = 6;
/// Pieces less similar than this in meaning are not candidates.
const MIN_SIMILARITY: f32 = 0.15;

/// Pieces by BM25 over the query's words (prefix matched) and the words of
/// the glossary concepts it mentions, title weighed over heading over text.
/// Words most pieces contain are left out.
pub fn by_words(index: &Index, query: &str) -> Result<Vec<i64>> {
    let total = index.count("SELECT COUNT(*) FROM chunks").max(1) as f64;
    let mut df = index.db.prepare_cached("SELECT COUNT(*) FROM chunks_fts WHERE chunks_fts MATCH ?1")?;
    let mut candidates = query::words(query);
    candidates.extend(glossary::related_words(query, &candidates));
    // in a small memory every word is in a large share of the pieces: a
    // word says nothing only when it is in many of them too
    let words: Vec<String> = candidates
        .into_iter()
        .filter(|w| {
            let n = df.query_row([format!("\"{w}\"*")], |r| r.get::<_, i64>(0)).unwrap_or(0);
            n < COMMON_MIN || n as f64 / total <= COMMON_WORD
        })
        .collect();
    crate::output::mark("search: common words dropped");
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let expr = words.iter().map(|w| format!("\"{w}\"*")).collect::<Vec<_>>().join(" OR ");
    let mut st = index.db.prepare_cached(
        "SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1 ORDER BY bm25(chunks_fts, 4.0, 2.0, 1.0) LIMIT ?2",
    )?;
    let rows = st.query_map(rusqlite::params![expr, CANDIDATES as i64], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
}

/// Matches with coverage of each independently anchored concept. This
/// is a narrow second ranking, not a replacement for lexical/meaning search.
pub fn concept_matches(index: &Index, text: &str) -> Result<Vec<i64>> {
    let words = query::words(text);
    let groups = glossary::anchored(text, &words);
    if !(2..=5).contains(&groups.len()) {
        return Ok(Vec::new());
    }
    // A direct two-term current title is stronger than a translated
    // match in prose. Body mentions or inactive records cannot veto it.
    if (2..=8).contains(&words.len()) {
        let terms: Vec<_> = words.iter().filter(|w| w.chars().count() >= 3).map(|w| format!("\"{w}\"*")).collect();
        let matches: Vec<_> = terms
            .iter()
            .enumerate()
            .flat_map(|(i, left)| terms[i + 1..].iter().map(move |right| format!("({left} AND {right})")))
            .collect();
        if !matches.is_empty() {
            let bound = format!("title:({})", matches.join(" OR "));
            let literal: bool = index.db.query_row(
                &format!(
                    "SELECT EXISTS (
                         SELECT 1 FROM chunks_fts
                         JOIN chunks c ON c.rowid = chunks_fts.rowid JOIN notes n ON n.path = c.path
                         WHERE chunks_fts MATCH ?1 AND COALESCE(({}), '') NOT IN ('superseded', 'archived', 'stale', 'draft')
                     )",
                    super::INDEX_STATUS
                ),
                [&bound],
                |r| r.get(0),
            )?;
            if literal {
                return Ok(Vec::new());
            }
        }
    }
    let expr = groups
        .into_iter()
        .map(|group| {
            let any = group.iter().map(|w| format!("\"{w}\"*")).collect::<Vec<_>>().join(" OR ");
            format!("({any})")
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut st = index.db.prepare_cached(
        "SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1 ORDER BY bm25(chunks_fts, 4.0, 2.0, 1.0), rowid LIMIT 24",
    )?;
    let hits = st.query_map([expr], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(hits)
}

/// The meaning ranking and how clearly its best piece stands out.
pub struct Meaning {
    pub ranked: Vec<(i64, f32)>,
    pub top: f32,
    /// How many standard deviations the best similarity is above the mean.
    pub top_z: f32,
}

impl Meaning {
    /// With no word in common, is the best match about the query, or just
    /// the least unrelated note? It must be close, or close and far ahead of
    /// the rest. Measured on bench/quality.py: topics memory holds, also
    /// asked in other languages, pass; topics it does not hold do not.
    pub fn is_enough(&self) -> bool {
        self.top >= 0.42 || (self.top >= 0.36 && self.top_z >= 4.0)
    }
}

/// Pieces by the similarity of their vector to the query's.
pub fn by_meaning(index: &Index, query: &str) -> Result<Meaning> {
    let mut m = Meaning { ranked: Vec::new(), top: 0.0, top_z: 0.0 };
    let q = embed::encoder().encode(query);
    if q.iter().all(|x| *x == 0.0) {
        return Ok(m);
    }
    let mut st = index.db.prepare_cached("SELECT rowid, vec FROM chunks")?;
    // Borrow SQLite's row buffer until the next step. Avoid allocating
    // and copying both a byte buffer and a float vector for every chunk.
    let mut scored = Vec::new();
    let mut rows = st.query([])?;
    while let Some(row) = rows.next()? {
        let rusqlite::types::ValueRef::Blob(bytes) = row.get_ref(1)? else { continue };
        scored.push((row.get(0)?, embed::similarity_le(&q, bytes)));
    }
    if !scored.is_empty() {
        let n = scored.len() as f32;
        let mean = scored.iter().map(|s| s.1).sum::<f32>() / n;
        let sd = (scored.iter().map(|s| (s.1 - mean).powi(2)).sum::<f32>() / n).sqrt();
        m.top = scored.iter().map(|s| s.1).fold(f32::MIN, f32::max);
        m.top_z = (m.top - mean) / sd.max(1e-6);
    }
    truncate_candidates(&mut scored);
    m.ranked = scored;
    Ok(m)
}

fn truncate_candidates(scored: &mut Vec<(i64, f32)>) {
    scored.retain(|s| s.1 >= MIN_SIMILARITY);
    embed::top_rows(scored, CANDIDATES);
}

#[cfg(test)]
mod cutoff {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn ties_and_cutoff_match_stable_sort(scores in prop::collection::vec(0u8..=10, 0..1024)) {
            let mut top: Vec<_> = scores.iter().enumerate().map(|(i, s)| (i as i64, f32::from(*s) / 10.0)).collect();
            let mut expected = top.clone();
            expected.retain(|s| s.1 >= MIN_SIMILARITY);
            expected.sort_by(|a,b| b.1.total_cmp(&a.1));
            expected.truncate(CANDIDATES);
            truncate_candidates(&mut top);
            prop_assert_eq!(top, expected);
        }
    }
}
