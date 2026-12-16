//! Candidate error pairs for an offline explanation, never for merging.
//! Work in one project's ordered, active symptoms. The bounded indexes are
//! hints; neither a template nor a MinHash collision is proof of a match.

use super::{overlap, own_words, signature};
use crate::code::parse::hash;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

const BUCKET: usize = 16;
const BANDS: usize = 8;

fn is_frame(l: &str) -> bool {
    l.starts_with("at ")
        || l.starts_with("File \"")
        || l.split_once(": ").is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn stack(symptom: &str) -> Option<u64> {
    let frames: Vec<_> = symptom
        .lines()
        .map(str::trim)
        .filter(|l| is_frame(l))
        .filter(|l| !crate::testrun::explain::library_frame(l))
        .take(3)
        .map(signature::normalize)
        .collect();
    (!frames.is_empty()).then(|| hash(&frames.join("|")))
}

/// MinHash over the informative words, three minima per band. SplitMix64's
/// finalizer mixes the same word into a different order for each minimum.
fn bands(terms: &[String]) -> [[u64; 3]; BANDS] {
    let mut out = [[u64::MAX; 3]; BANDS];
    for word in terms {
        let h = hash(word);
        for (i, m) in out.iter_mut().flatten().enumerate() {
            let x = h.wrapping_add((i as u64).wrapping_mul(0x9e3779b97f4a7c15));
            let x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            let x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
            *m = (*m).min(x ^ (x >> 31));
        }
    }
    out
}

struct Sample {
    id: String,
    terms: Vec<String>,
    stack: Option<u64>,
}

struct Template {
    representative: usize,
    slots: Vec<Option<u64>>,
}

/// Drain-style fixed-depth tree: length, first token, then a short list of
/// patterns. Changing positions become wildcards. At least 80% of all
/// positions must still be fixed, not just 80% of the remaining ones.
#[derive(Default)]
struct Templates(HashMap<(usize, u64), VecDeque<Template>>);

impl Templates {
    fn observe(&mut self, tokens: &[u64], i: usize) -> Option<usize> {
        let bucket = self.0.entry((tokens.len(), *tokens.first()?)).or_default();
        let matches = |t: &Template| t.slots.iter().zip(tokens).filter(|(a, b)| **a == Some(**b)).count();
        if let Some(t) = bucket.iter_mut().max_by_key(|t| matches(t))
            && matches(t) * 5 >= tokens.len() * 4
        {
            for (slot, word) in t.slots.iter_mut().zip(tokens) {
                if *slot != Some(*word) {
                    *slot = None;
                }
            }
            return Some(t.representative);
        }
        if bucket.len() == BUCKET {
            bucket.pop_front();
        }
        bucket.push_back(Template { representative: i, slots: tokens.iter().copied().map(Some).collect() });
        None
    }
}

#[derive(Default)]
pub struct Detector {
    templates: Templates,
    buckets: HashMap<(usize, [u64; 3]), VecDeque<usize>>,
    samples: Vec<Sample>,
}

impl Detector {
    /// Returns at most one prior unlinked record with its exact word
    /// Jaccard score. Active IDs are unique within this project.
    pub fn observe(&mut self, id: &str, symptom: &str, linked: &HashSet<(String, String)>) -> Option<(&str, f32)> {
        // Python puts the useful line after its frames. Avoid treating
        // a repeated traceback heading as a diagnosis.
        let line = symptom.lines().map(str::trim).take(64).find(|l| !is_frame(l) && super::says_something(l))?;
        let message = signature::message(&signature::normalize(line));
        let terms = own_words(&message);
        if !(4..=64).contains(&terms.len()) {
            return None;
        }
        let fingerprint = stack(symptom);
        let i = self.samples.len();
        let tokens: Vec<_> = message.split_whitespace().take(64).map(hash).collect();
        let template = self.templates.observe(&tokens, i);
        let mut candidates: BTreeSet<_> = template.into_iter().collect();
        for band in bands(&terms).into_iter().enumerate() {
            let bucket = self.buckets.entry(band).or_default();
            candidates.extend(bucket.iter().copied());
            if bucket.len() == BUCKET {
                bucket.pop_front();
            }
            bucket.push_back(i);
        }
        let best = candidates
            .into_iter()
            .filter_map(|j| {
                let other = &self.samples[j];
                if id == other.id || matches!((fingerprint, other.stack), (Some(a),Some(b)) if a != b) {
                    return None;
                }
                let same_stack = fingerprint.is_some() && fingerprint == other.stack;
                let threshold = if same_stack { 2.0 / 3.0 } else { 0.8 };
                let score = overlap(&terms, &other.terms);
                if score < threshold
                    || linked.contains(&(id.to_string(), other.id.clone()))
                    || linked.contains(&(other.id.clone(), id.to_string()))
                {
                    return None;
                }
                Some((j, score))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        self.samples.push(Sample { id: id.to_string(), terms, stack: fingerprint });
        best.map(|(j, s)| (self.samples[j].id.as_str(), s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_noise_and_library_frames_do_not_change_the_stack() {
        let a = "timeout\n at retry (/work/src/retry.ts:9:2)";
        let b = "timeout\n at foo (/work/node_modules/http/call.js:1:2)\n at retry (/new/src/retry.ts:45:1)";
        assert_eq!(stack(a), stack(b));
        assert_ne!(stack(a), stack("timeout\n at parse (/work/src/parse.ts:9:2)"));
        assert!(stack("timeout\n at foo (/work/node_modules/http/call.js:1:2)").is_none());
    }

    #[test]
    fn template_does_not_erase_the_whole_message() {
        let mut t = Templates::default();
        assert_eq!(t.observe(&[1, 2, 3, 4, 5], 0), None);
        assert_eq!(t.observe(&[1, 2, 3, 4, 8], 1), Some(0));
        assert_eq!(t.observe(&[1, 2, 3, 7, 8], 2), None);
    }

    #[test]
    fn minhash_finds_reordered_words_but_never_infers_links_from_generic_frames() {
        let mut d = Detector::default();
        let linked = HashSet::from([("e1".into(), "e2".into())]);
        assert_eq!(d.observe("e1", "checksum mismatch during catalog refresh", &linked), None);
        assert_eq!(d.observe("e2", "catalog refresh checksum mismatch during", &linked), None);
        assert!(d.observe("e3", "during catalog refresh checksum mismatch", &linked).is_some());
        assert_eq!(d.observe("e4", "error: test failed", &linked), None);
        assert_eq!(d.observe("e5", "error: test failed", &linked), None);
    }

    #[test]
    fn traceback_header_is_not_the_message() {
        let mut d = Detector::default();
        let linked = HashSet::new();
        let base = "Traceback (most recent call last):\n File \"/src/auth.py\", line 17, in check\nRuntimeError: could not find user in directory";
        assert_eq!(d.observe("e1", base, &linked), None);
        assert_eq!(d.observe("e2", &base.replace("17", "102"), &linked).unwrap().0, "e1");
    }

    #[test]
    fn near_message_with_different_trace_does_not_match() {
        let mut d = Detector::default();
        let linked = HashSet::new();
        let base = "worker failed to refresh payment cache for tenant green\n at cache (/src/cache.ts:8:1)";
        assert_eq!(d.observe("e1", base, &linked), None);
        assert_eq!(d.observe("e2", &base.replace("cache.ts", "parse.ts"), &linked), None);
        assert_eq!(d.observe("e3", &base.replace("green", "blue"), &linked).unwrap().0, "e1");
    }
}
