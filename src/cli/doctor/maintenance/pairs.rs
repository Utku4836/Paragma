//! Pair candidates by their less common words, not by comparing every
//! vector with every other vector. This pass offers a second opinion on
//! existing records; it does not merge or supersede anything.

use super::Review;
use crate::index::Index;
use crate::note::Kind;
use crate::record;
use anyhow::Result;
use std::collections::{BTreeSet, HashMap};

struct Item {
    id: String,
    kind: Kind,
    text: String,
    words: Vec<String>,
}

impl Item {
    fn new(id: String, kind: Kind, text: &str) -> Option<Self> {
        // Large notes split into sections don't have a single topic.
        // Do not flag a duplicate based on one shared section.
        if text.len() > 8192 || id.is_empty() {
            return None;
        }
        let text = record::plain(kind, text);
        let words = record::words(&text);
        if !(2..=256).contains(&words.len()) {
            return None;
        }
        Some(Self { id, kind, text, words })
    }

    fn compare(&self, other: &Self) -> Option<bool> {
        if self.id == other.id || self.kind != other.kind {
            return None;
        }
        // Linear intersection of sorted distinct terms.
        let (mut left, mut right, mut matches) = (0, 0, 0);
        while left < self.words.len() && right < other.words.len() {
            match self.words[left].cmp(&other.words[right]) {
                std::cmp::Ordering::Less => left += 1,
                std::cmp::Ordering::Greater => right += 1,
                std::cmp::Ordering::Equal => {
                    left += 1;
                    right += 1;
                    matches += 1;
                }
            }
        }
        if matches < 2 {
            return None;
        }
        let union = self.words.len() + other.words.len() - matches;
        if matches * 2 >= union && record::contradicts(&self.text, &other.text) {
            // Templates can share most of a sentence while the subject
            // AND the value change. Require a single substitution (e.g.
            // enable/disable), or identical terms apart from numbers.
            // Don't fall through and call an uncertain pair a duplicate.
            let named = |w: &&String| w.chars().any(char::is_alphabetic);
            return (self.words.len().max(other.words.len()) - matches <= 1
                || self.words.iter().filter(named).eq(other.words.iter().filter(named)))
            .then_some(true);
        }
        if matches * 100 >= union * 82 && (matches >= 5 || self.text.eq_ignore_ascii_case(&other.text)) {
            return Some(false);
        }
        None
    }
}

fn check(items: &[Item], review: &mut Review) -> (usize, usize) {
    // Use two rarest terms and at most 32 earlier candidates per term.
    // Even an archive of identical notes costs a bounded amount per note.
    let mut frequency: HashMap<&str, usize> = HashMap::new();
    for item in items {
        for word in &item.words {
            *frequency.entry(word).or_default() += 1;
        }
    }
    let mut postings: HashMap<&str, Vec<usize>> = HashMap::new();
    let (mut conflicts, mut similar) = (0, 0);
    for (i, item) in items.iter().enumerate() {
        let mut keys: Vec<&str> = item
            .words
            .iter()
            .map(String::as_str)
            .filter(|w| frequency[w] > 1 && w.chars().any(char::is_alphabetic))
            .collect();
        keys.sort_by_key(|w| frequency[w]);
        let mut candidates = BTreeSet::new();
        for key in keys.iter().take(2) {
            if let Some(ids) = postings.get(key) {
                candidates.extend(ids.iter().copied());
            }
        }
        // Keep a conflict even if a closer duplicate was seen first.
        let mut duplicate = None;
        for j in candidates {
            let other = &items[j];
            match item.compare(other) {
                Some(true) => {
                    review.add(
                        95,
                        format!("{} and {} may contradict: read both before relying on them", other.id, item.id),
                    );
                    conflicts += 1;
                    duplicate = None;
                    break;
                }
                Some(false) => duplicate = Some(other),
                None => {}
            }
        }
        if let Some(other) = duplicate {
            review.add(60, format!("{} and {} look similar: compare with pg read before combining", other.id, item.id));
            similar += 1;
        }
        for key in keys {
            let ids = postings.entry(key).or_default();
            if ids.len() < 32 {
                ids.push(i);
            }
        }
    }
    (conflicts, similar)
}

pub(super) fn collect(index: &Index, review: &mut Review) -> Result<(usize, usize)> {
    let mut st = index.db.prepare(
        "SELECT c.ref, c.kind, c.text FROM chunks c JOIN notes n ON n.path = c.path
         WHERE COALESCE(n.status, '') NOT IN ('archived','superseded')
         AND (c.kind='rule' OR (c.kind='decision' AND c.heading IN ('','Decision'))
             OR (c.kind='note' AND c.heading='' AND n.size < 1500))
         ORDER BY c.path, c.rowid",
    )?;
    let mut rows = st.query([])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        let kind = Kind::parse(row.get_ref(1)?.as_str()?);
        items.extend(Item::new(row.get(0)?, kind, row.get_ref(2)?.as_str()?));
    }
    Ok(check(&items, review))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_template_is_not_a_subject() {
        let decision = |id: &str, text| Item::new(id.to_string(), Kind::Decision, text).unwrap();
        let original = decision("d1", "Use a partial margin for permission; the value is 327 requests.");
        let different = decision("d2", "Use a split blocklist for permission; the value is 155 requests.");
        let changed = decision("d3", "Use a partial margin for permission; the value is 155 requests.");
        assert_eq!(original.compare(&different), None);
        assert_eq!(original.compare(&changed), Some(true));
        let before = decision("d4", "Allow between 10 and 15 requests per minute");
        let after = decision("d5", "Allow between 20 and 30 requests per minute");
        assert_eq!(before.compare(&after), Some(true));
    }

    #[test]
    fn opposite_settings_need_a_clear_direction() {
        assert!(record::contradicts("Yedekleme açık", "Yedekleme kapalı"));
        assert!(record::contradicts("ALLOW uploads", "deny uploads"));
        assert!(!record::contradicts("enable and disable uploads", "enable uploads"));
        assert!(!record::contradicts("allow uploads", "enable uploads"));
    }

    #[test]
    fn possible_conflicts_outrank_near_duplicates() {
        let rule = |id: &str, text| Item::new(id.to_string(), Kind::Rule, text).unwrap();
        let items = [
            rule("r1", "Enable retries for invoice settlement"),
            rule("r2", "Disable retries for invoice settlement"),
            rule("r3", "The product is under warranty for 90 days"),
            rule("r4", "The product is under warranty for 30 days"),
            rule("r5", "Local builds use the documented compiler version"),
            rule("r6", "Local builds use the documented compiler version only"),
            rule("r7", "Disable the splash screen"),
        ];
        let mut review = Review::default();
        assert_eq!(check(&items, &mut review), (2, 1));
        let lines = review.lines();
        assert!(lines[0].contains("r1 and r2"));
        assert!(lines[1].contains("r3 and r4"));
        assert!(lines[2].contains("r5 and r6"));
    }
}
