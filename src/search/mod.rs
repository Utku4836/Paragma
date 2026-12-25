//! Search: how close a piece is in meaning to the query, plus how much of
//! the query's words it has. A question in one language finds a note in
//! another; an error line or a code name goes by its exact words. Near
//! duplicates fold into one result.

pub mod bearing;
mod dedup;
pub mod evidence;
pub mod graph;
pub mod query;
mod rank;

pub use query::words as words_of;
pub use query::{QueryKind, classify};

use crate::embed;
use crate::index::Index;
use crate::note::Kind;
use anyhow::Result;
use std::{collections::HashMap, sync::Arc};

/// Meaning this close or less is no sign of a match: texts on unrelated
/// things are often this alike.
const APART: f64 = 0.25;
/// A share of the words this small or less is chance: a question's "again"
/// or "file" is in many notes.
const FEW_WORDS: f64 = 0.3;
/// What having all of the query's words adds to closeness in meaning (1 at
/// most). Measured on labelled questions in seven languages: meaning alone
/// ranks nearly as well, and more than this lets a question's own words
/// ("how", "file") lift notes about something else.
const WORDS: f64 = 0.1;
/// ... for an error line or a code name, whose words are what it is.
const EXACT_WORDS: f64 = 0.6;
/// With nothing this close in meaning (a share of the words helps by
/// `BOTH`) and no piece with `SAID` of the words, memory holds nothing on
/// the query.
const CLOSE: f64 = 0.37;
/// ... for a query of a word or a few: they say less, and match less closely.
const CLOSE_IN_A_WORD: f64 = 0.3;
/// What having all of the query's words counts for a piece not read for
/// meaning yet (written a moment ago): as much as being close in meaning,
/// so it keeps its place beside the pieces already read.
const UNREAD_WORDS: f64 = 0.6;
const BOTH: f64 = 0.2;
const SAID: f64 = 0.5;
/// The best pieces looked at.
const LOOKED_AT: usize = 200;

/// Which routes returned this result, not a probability the note is true.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MatchSignal {
    pub words: bool,
    pub meaning: bool,
}

impl MatchSignal {
    pub const fn label(self) -> &'static str {
        match (self.words, self.meaning) {
            (true, true) => "words + meaning",
            (true, false) => "words",
            (false, true) => "meaning only",
            (false, false) => "unclassified match",
        }
    }

    pub const fn support(self) -> &'static str {
        match (self.words, self.meaning) {
            (true, true) => "corroborated",
            (true, false) | (false, true) => "single signal",
            _ => "unclassified",
        }
    }
}

/// The record's explicit status in this index snapshot. An unmarked note
/// is not proof that a decision continues to hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecordStatus {
    #[default]
    Unmarked,
    Active,
    Superseded,
    Archived,
    Stale,
    Draft,
}

impl RecordStatus {
    pub(crate) fn from_props(raw: &str) -> Self {
        match raw {
            "active" => Self::Active,
            "superseded" => Self::Superseded,
            "archived" => Self::Archived,
            "stale" => Self::Stale,
            "draft" => Self::Draft,
            _ => Self::Unmarked,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Unmarked => "unmarked",
            Self::Active => "active",
            Self::Superseded => "superseded",
            Self::Archived => "archived",
            Self::Stale => "stale",
            Self::Draft => "draft",
        }
    }

    pub const fn is_current(self) -> bool {
        matches!(self, Self::Active | Self::Unmarked)
    }
}

// For the index's notes table (aliased as n). Legacy replacements carry
// this property even when the ordinary sort status is still "active".
pub(crate) const INDEX_STATUS: &str = "CASE WHEN n.kind = 'decision' AND
    json_type(CASE WHEN json_valid(n.props) THEN n.props ELSE '{}' END, '$.superseded_by') = 'text'
    THEN 'superseded' ELSE n.status END";

#[derive(Clone, Debug)]
pub struct Hit {
    /// Where the note is, in the project.
    pub path: String,
    /// The piece's id: the note id, or a rule id.
    pub id: String,
    pub kind: Kind,
    pub heading: String,
    pub text: String,
    pub score: f64,
    pub signal: MatchSignal,
    pub status: RecordStatus,
    /// Requested by user-facing search only; from the same snapshot as text.
    pub props: Option<serde_json::Value>,
    /// Only a complete indexed Decision section, never the matched excerpt.
    pub decision: Option<Arc<str>>,
    /// The piece's meaning vector; empty while it waits for one.
    pub vec: Vec<f32>,
    /// Near duplicates folded into this result.
    pub similar: usize,
}

pub fn find(index: &Index, query: &str) -> Result<Vec<Hit>> {
    find_impl(index, query, false)
}

pub fn find_with_evidence(index: &Index, query: &str) -> Result<Vec<Hit>> {
    find_impl(index, query, true)
}

fn find_impl(index: &Index, query: &str, with_evidence: bool) -> Result<Vec<Hit>> {
    // every query below reads one snapshot: a parallel write replacing a
    // note's pieces meanwhile must not make a found piece vanish
    let _snapshot = index.db.unchecked_transaction()?;
    find_in_snapshot(index, query, with_evidence)
}

/// Search within a read transaction already held by the caller.
pub(crate) fn find_in_snapshot(index: &Index, query: &str, with_evidence: bool) -> Result<Vec<Hit>> {
    crate::output::mark("search: start");
    let alike = rank::alike(index, query)?;
    crate::output::mark("search: meaning");
    // pieces not read for meaning yet can only be found by their words: any
    // of them counts then
    let read = alike.len() as i64 >= index.count("SELECT COUNT(*) FROM chunks WHERE asks_for IS NULL");
    let words = rank::words_in(index, query, !read)?;
    crate::output::mark("search: words");
    let most_words = words.values().copied().fold(0.0, f64::max);
    let closest = alike.iter().map(|s| f64::from(s.1)).fold(0.0, f64::max);
    if std::env::var_os("PG_EXPLAIN").is_some() {
        eprintln!("explain: {:?}, closest in meaning {closest:.3}, most words {most_words:.3}", classify(query));
    }
    let (word_weight, close) = match classify(query) {
        QueryKind::Sentence => (WORDS, CLOSE),
        QueryKind::Words => (WORDS, CLOSE_IN_A_WORD),
        QueryKind::ErrorLine | QueryKind::Code => (EXACT_WORDS, CLOSE),
    };
    if read && closest + BOTH * most_words < close && most_words < SAID {
        return Ok(Vec::new()); // nothing in memory is about this
    }
    let above = |x: f64, floor: f64| ((x - floor) / (1.0 - floor)).max(0.0);
    let mut score: HashMap<i64, (f64, MatchSignal)> = HashMap::new();
    let known: std::collections::HashSet<i64> = alike.iter().map(|a| a.0).collect();
    for (piece, s) in alike {
        let s = above(f64::from(s), APART);
        if s > 0.0 {
            score.insert(piece, (s, MatchSignal { meaning: true, words: false }));
        }
    }
    for (piece, s) in words {
        let unread = !known.contains(&piece);
        let s = if unread { s } else { above(s, FEW_WORDS) };
        if s > 0.0 {
            let (score, signal) = score.entry(piece).or_default();
            *score += s * if unread { UNREAD_WORDS.max(word_weight) } else { word_weight };
            signal.words = true;
        }
    }
    let mut score: Vec<_> = score.into_iter().collect();
    score.sort_by(|a, b| b.1.0.total_cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
    score.truncate(LOOKED_AT);
    let mut hits = Vec::with_capacity(score.len());
    let mut st = index.db.prepare_cached(&format!(
        "SELECT c.path, c.ref, c.kind, c.heading, c.text,
                {INDEX_STATUS},
                v.vec, CASE WHEN ?2 THEN n.props ELSE NULL END
         FROM chunks c JOIN notes n ON n.path = c.path LEFT JOIN vectors v ON v.key = c.key WHERE c.rowid = ?1"
    ))?;
    for (rowid, (s, signal)) in score {
        let h = st.query_row(rusqlite::params![rowid, with_evidence], |r| {
            let kind = Kind::parse(&r.get::<_, String>(2)?);
            let status = RecordStatus::from_props(r.get::<_, Option<String>>(5)?.as_deref().unwrap_or(""));
            Ok(Hit {
                path: r.get(0)?,
                id: r.get(1)?,
                kind,
                heading: r.get(3)?,
                text: r.get(4)?,
                score: s * kind_weight(kind) * status_weight(status),
                signal,
                status,
                props: r.get::<_, Option<String>>(7)?.and_then(|p| serde_json::from_str(&p).ok()),
                decision: None,
                vec: embed::from_bytes(&r.get::<_, Option<Vec<u8>>>(6)?.unwrap_or_default()),
                similar: 0,
            })
        });
        hits.push(h?);
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    fill_decisions(index, &mut hits)?;
    crate::output::mark("search: hits read");
    Ok(dedup::fold(hits))
}

fn fill_decisions(index: &Index, hits: &mut [Hit]) -> Result<()> {
    let mut statements: HashMap<String, Option<Arc<str>>> = HashMap::new();
    let mut st = index.db.prepare_cached(
        "SELECT heading, text FROM chunks WHERE path = ?1 AND ref = ?2 AND kind = 'decision'
         AND (heading = '' OR heading = 'decision' COLLATE NOCASE) ORDER BY rowid",
    )?;
    for hit in hits.iter_mut().filter(|h| h.kind == Kind::Decision) {
        hit.decision = match statements.entry(hit.path.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.get().clone(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let mut picked = None;
                let mut rows = st.query(rusqlite::params![hit.path, hit.id])?;
                while let Some(row) = rows.next()? {
                    let heading: String = row.get(0)?;
                    let body: String = row.get(1)?;
                    // Short notes carry the whole body; long notes carry
                    // full sections and may also have a preamble.
                    let statement = if heading.is_empty() {
                        crate::note::Note { body, ..Default::default() }.section("Decision")
                    } else {
                        Some(body)
                    };
                    if let Some(statement) = statement.filter(|s| !s.trim().is_empty()) {
                        picked = Some(Arc::from(statement));
                        break;
                    }
                }
                entry.insert(picked).clone()
            }
        };
    }
    Ok(())
}

/// What a pick says at most: a record read right after a search for the
/// same words moves up, never past a much better match.
const PICKED: f64 = 1.25;
/// Searches looked back on.
const PICKS: usize = 300;
/// The share of a query's words a past search must have had.
const SAME_QUESTION: f64 = 0.5;

/// Moves up the records read right after a search for mostly the same
/// words (state: `picked`): what answered that question before. Then sorts
/// again.
pub fn weigh_picks(hits: &mut [Hit], state: &crate::state::State, query: &str) {
    let picks = state.picks(PICKS);
    if picks.is_empty() {
        return;
    }
    let mine = query::words(query);
    if mine.is_empty() {
        return;
    }
    let same = |q: &str| {
        let theirs = query::words(q);
        let shared = mine.iter().filter(|w| theirs.contains(w)).count() as f64;
        shared / (mine.len().max(theirs.len()) as f64) >= SAME_QUESTION
    };
    let picked: Vec<&String> = picks.iter().filter(|(q, _)| same(q)).map(|(_, id)| id).collect();
    if picked.is_empty() {
        return;
    }
    for h in hits.iter_mut() {
        if picked.contains(&&h.id) {
            h.score *= PICKED;
        }
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
}

/// Moves error records by how their fixes did when shown before
/// (state/outcome.rs): at most a fifth either way, and not at all before
/// two outcomes. Then sorts again.
pub fn weigh_outcomes(hits: &mut [Hit], state: &crate::state::State) {
    if !state.has_outcomes() {
        return; // nothing learned yet: one small read
    }
    for h in hits.iter_mut().filter(|h| h.kind == Kind::Error) {
        if let Ok(t) = state.track(&h.id) {
            h.score *= t.factor();
        }
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
}

/// Every kind of record weighs the same: the one that answers wins, a note
/// as much as a decision (measured on real notes: preferring rules and
/// decisions put the note that answered below them). The project note
/// touches every topic of the work (goal, steps, handoffs): it comes after
/// the record about the topic itself.
fn kind_weight(k: Kind) -> f64 {
    match k {
        Kind::Project => 0.7,
        Kind::Rule | Kind::Decision | Kind::Error | Kind::Note => 1.0,
    }
}

fn status_weight(status: RecordStatus) -> f64 {
    match status {
        RecordStatus::Superseded => 0.5,
        RecordStatus::Archived => 0.4,
        RecordStatus::Stale => 0.8,
        RecordStatus::Active | RecordStatus::Unmarked | RecordStatus::Draft => 1.0,
    }
}
