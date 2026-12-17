//! Software and business terms across Latin-script languages
//! (glossary.txt): a query word found there is also searched as the other
//! words of its concept, so "kdv" finds notes about "vat" and "iadesi" notes
//! about "refund". The meaning model alone does not link such words.

use std::sync::OnceLock;

static TEXT: &str = include_str!("glossary.txt");
static TR_EN: &str = include_str!("concepts-tr-en.txt");

fn parse(text: &'static str) -> impl Iterator<Item = Vec<String>> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split('|').map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect())
}

/// The established search expansions remain separate from optional concept coverage.
fn concepts() -> &'static [Vec<String>] {
    static C: OnceLock<Vec<Vec<String>>> = OnceLock::new();
    C.get_or_init(|| parse(TEXT).collect())
}

fn coverage_concepts() -> &'static [Vec<String>] {
    static C: OnceLock<Vec<Vec<String>>> = OnceLock::new();
    C.get_or_init(|| {
        let mut groups = concepts().to_vec();
        for group in parse(TR_EN) {
            if let Some(base) = groups.iter_mut().find(|g| g.first() == group.first()) {
                for term in group {
                    if !base.contains(&term) {
                        base.push(term);
                    }
                }
            } else {
                groups.push(group);
            }
        }
        groups
    })
}

/// Distinct concepts with an explicit query anchor. Synonyms inside one
/// concept are alternatives, not separate evidence for the same term.
pub(super) fn anchored(query: &str, words: &[String]) -> Vec<&'static [String]> {
    anchors_in(coverage_concepts(), query, words)
}

fn anchors_in(groups: &'static [Vec<String>], query: &str, words: &[String]) -> Vec<&'static [String]> {
    let lower = query.replace('İ', "i").to_lowercase();
    groups
        .iter()
        .filter(|concept| {
            concept.iter().any(|term| {
                if term.contains(' ') {
                    let mut occurrences = lower.match_indices(term);
                    occurrences.any(|(start, part)| {
                        let before = lower[..start].chars().next_back();
                        let after = lower[start + part.len()..].chars().next();
                        before.is_none_or(|c| !c.is_alphanumeric()) && after.is_none_or(|c| !c.is_alphanumeric())
                    })
                } else {
                    words.iter().any(|w| matches(w, term))
                }
            })
        })
        .map(Vec::as_slice)
        .collect()
}

/// Words of the concepts the query mentions, besides the ones it uses; only
/// single words (what word search can look for).
pub fn related_words(query: &str, words: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for concept in anchors_in(concepts(), query, words) {
        for term in concept.iter().filter(|t| !t.contains(' ')) {
            if !words.contains(term) && !out.contains(term) {
                out.push(term.clone());
            }
        }
    }
    out
}

/// A query word matches a glossary word when they are equal, or one starts
/// with the other and the rest is a short ending (iade -> iadesi, redondear
/// -> redondea). Words of three letters or fewer only match whole, and
/// four-letter ones take endings of two letters at most ("para" is not
/// "paralel").
fn matches(word: &str, term: &str) -> bool {
    if word == term {
        return true;
    }
    // Latin keyboards often leave Turkish dotless i unmarked. Keep the
    // original word for FTS; fold only the glossary comparison.
    let word = std::borrow::Cow::from(word);
    let term = std::borrow::Cow::from(term);
    let word = if word.contains('ı') { std::borrow::Cow::Owned(word.replace('ı', "i")) } else { word };
    let term = if term.contains('ı') { std::borrow::Cow::Owned(term.replace('ı', "i")) } else { term };
    let (word, term) = (word.as_ref(), term.as_ref());
    if word == term {
        return true;
    }
    let (w, t) = (word.chars().count(), term.chars().count());
    if t <= 3 {
        return false;
    }
    if word.starts_with(term) {
        return (t >= 5 && w - t <= 3) || (t == 4 && w - t <= 2);
    }
    term.starts_with(word) && w >= 6 && t - w <= 2
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/search/glossary.rs"]
mod tests;
