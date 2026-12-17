//! Adaptation: pg learns from what the agent did with what it was told.
//!
//! - Each kind of hint keeps how often it was said and how often the agent
//!   acted on it after (ran a recipe, confirmed or fixed an outdated note,
//!   tidied). A kind seldom acted on gets quieter, one often acted on louder;
//!   never silent (a quiet kind is still said when there is room).
//! - A note's liveness comes from all its uses, each fading with time
//!   (ACT-R's base-level activation, Anderson 1993): a note used often stays
//!   alive long after its last use, one used once fades like any memory.

use super::{Facts, Hint};
use crate::state::journal::Did;
use std::collections::{HashMap, HashSet};

/// Said this often before what it does with it counts.
pub const LEARN_AFTER: usize = 3;
/// How fast a use fades (ACT-R's usual d).
pub const DECAY: f64 = 0.5;

/// A hint said to a conversation: whose, which, when.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub conversation: String,
    pub key: String,
    pub at: i64,
}

/// The kind of a hint: its key before ':'.
pub fn kind(key: &str) -> &str {
    key.split(':').next().unwrap_or(key)
}

/// For each kind of hint that can be followed: (said, acted on).
/// Only the last matching event per conversation and kind matters. Do not
/// rescan weeks of events for every hint or every command in that log.
pub fn usage(f: &Facts, said: &[Said]) -> HashMap<String, (usize, usize)> {
    let mut out: HashMap<String, (usize, usize)> = HashMap::new();
    let mut last = HashMap::new();
    for s in said {
        let k = kind(&s.key);
        if matches!(k, "recipes" | "outdated" | "tidy") {
            last.insert((s.conversation.as_str(), k), None::<i64>);
        }
    }
    if last.is_empty() {
        return out;
    }
    let tested: HashSet<_> =
        f.runs.iter().filter(|r| r.passed > 0 || !r.failing.is_empty()).map(|r| r.command.as_str()).collect();
    for e in &f.journal {
        let mut acted = |k| {
            if let Some(time) = last.get_mut(&(e.conversation.as_str(), k)) {
                *time = (*time).max(Some(e.at));
            }
        };
        match &e.did {
            Did::Run { command, .. }
                if tested.contains(command.as_str())
                    || super::errors::purpose(command) != super::errors::Purpose::Other =>
            {
                acted("recipes")
            }
            Did::Write { kind, .. } if matches!(kind.as_str(), "confirm" | "error" | "decision") => acted("outdated"),
            Did::Rm { .. } => {
                acted("outdated");
                acted("tidy");
            }
            Did::Mv { .. } => acted("tidy"),
            _ => {}
        }
    }
    for s in said {
        let k = kind(&s.key);
        if let Some(time) = last.get(&(s.conversation.as_str(), k)) {
            let e = out.entry(k.to_string()).or_default();
            e.0 += 1;
            e.1 += usize::from(time.is_some_and(|at| at >= s.at));
        }
    }
    out
}

/// Posterior mean for a uniform Beta(1,1) prior: what already drives
/// adaptation. An empty sample is neutral, not a failure.
pub fn beta(yes: usize, n: usize) -> f64 {
    (yes.min(n) as f64 + 1.0) / (n as f64 + 2.0)
}

/// Two-sided Wilson 95% score interval. Describes the observations; does
/// not assume failure just because the project has very few examples.
pub fn wilson(yes: usize, n: usize) -> (f64, f64) {
    if n == 0 {
        return (0.0, 1.0);
    }
    let p = yes.min(n) as f64 / n as f64;
    let n = n as f64;
    let z = 1.959963984540054;
    let denom = n + z * z;
    let centre = (p * n + z * z / 2.0) / denom;
    let radius = z * (n * p * (1.0 - p) + z * z / 4.0).sqrt() / denom;
    ((centre - radius).max(0.0), (centre + radius).min(1.0))
}

/// Diagnostic only. FSRS-4.5 retrievability curve, R(S) = 90%. We have
/// confirmations, not graded flashcards: use the longest interval between
/// explicit confirmations as S, bounded by pg's existing 90 days and one
/// year. Reading a note does not confirm it. Returns (review time, R);
/// retrievability is not the probability that the code has changed.
pub fn review(now: i64, changed: i64, confirmations: &[i64]) -> (i64, f64) {
    let day = 86_400;
    let mut last = None;
    let mut stability = 90 * day;
    for &t in confirmations.iter().filter(|&&t| t > 0 && t <= now) {
        if let Some(prev) = last {
            stability = stability.max(t.saturating_sub(prev).min(365 * day));
        }
        last = Some(t);
    }
    let start = changed.max(last.unwrap_or(0)).min(now);
    let age = now.saturating_sub(start) as f64;
    (start.saturating_add(stability), (1.0 + 19.0 / 81.0 * age / stability as f64).sqrt().recip())
}

/// Each hint's weight times how its kind fared: (acted + 1) / (said + 2),
/// around 1 for a kind not known yet, between 0.5 and 1.5.
pub fn adapt(mut hints: Vec<Hint>, usage: &HashMap<String, (usize, usize)>) -> Vec<Hint> {
    for h in &mut hints {
        if let Some(&(said, acted)) = usage.get(kind(&h.key))
            && said >= LEARN_AFTER
        {
            let rate = beta(acted, said);
            h.weight = ((h.weight as f64) * (0.5 + rate)).round().max(1.0) as u32;
            h.why = format!("{} (acted on {acted} of {said} times)", h.why);
        }
    }
    hints
}

/// Uses closer than this are one use (a note read and written in the same
/// sitting, its write and its file's time).
const ONE_SITTING: i64 = 3600;

/// ACT-R base-level activation of something used at these times: the log
/// of the sum, over its uses, of the days since each to the power -DECAY.
/// A use counts as at least an hour old.
pub fn activation(uses: &[i64], now: i64) -> f64 {
    let mut times: Vec<i64> = uses.to_vec();
    times.sort_unstable();
    let mut sum = 0.0;
    let mut last: Option<i64> = None;
    for t in times {
        if last.is_some_and(|l| t.saturating_sub(l) < ONE_SITTING) {
            continue;
        }
        last = Some(t);
        sum += (now.saturating_sub(t).max(3600) as f64 / 86_400.0).powf(-DECAY);
    }
    if sum > 0.0 { sum.ln() } else { f64::NEG_INFINITY }
}

/// Whether something is as alive as a thing used once `days` ago, or more.
pub fn alive(uses: &[i64], now: i64, days: i64) -> bool {
    activation(uses, now) >= activation(&[now.saturating_sub(days.saturating_mul(86_400))], now)
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/kernel/adapt.rs"]
mod tests;

#[cfg(test)]
mod evidence_tests {
    use super::*;
    use crate::state::journal::Entry;
    use crate::testrun::Run;

    #[test]
    fn usage_is_scoped_to_the_conversation_kind_and_time() {
        let action = |seq, at, did| Entry { seq, at, did, conversation: "a".into() };
        let f = Facts {
            journal: vec![
                action(1, 12, Did::Rm { what: "n2".into() }),
                action(2, 3, Did::Mv { from: "a".into(), to: "b".into() }),
                action(3, 9, Did::Run { command: "./custom".into(), passed: true, failing: 0 }),
            ],
            runs: vec![Run { command: "./custom".into(), passed: 1, ..Run::default() }],
            ..Facts::default()
        };
        let said = |at, c: &str, k: &str| Said { at, conversation: c.into(), key: k.into() };
        let result = usage(
            &f,
            &[
                said(9, "a", "recipes"),
                said(10, "a", "recipes"),
                said(0, "b", "recipes"),
                said(4, "a", "tidy:n2"),
                said(12, "a", "outdated:n2"),
                said(0, "a", "cut"),
            ],
        );
        assert_eq!(
            result,
            HashMap::from([("recipes".into(), (3, 1)), ("tidy".into(), (1, 1)), ("outdated".into(), (1, 1))])
        );
    }

    #[test]
    fn sparse_samples_are_uncertain() {
        assert_eq!(beta(0, 0), 0.5);
        assert_eq!(wilson(0, 0), (0.0, 1.0));
        assert_eq!(beta(2, 2), 0.75);
        assert!((wilson(2, 2).0 - 0.34238).abs() < 0.00001);
        assert!(wilson(20, 20).0 > wilson(2, 2).0);
        assert!(activation(&[i64::MIN, i64::MAX], i64::MAX).is_finite());
    }

    #[test]
    fn review_is_a_bounded_estimate_not_a_read_counter() {
        let d = 86_400;
        let (due, r) = review(91 * d, d, &[]);
        assert_eq!(due, 91 * d);
        assert!((r - 0.9).abs() < 1e-8);
        assert!(review(180 * d, d, &[]).1 < r);
        assert_eq!(review(180 * d, d, &[d, 151 * d, 500 * d]).0, 301 * d);
        assert_eq!(review(600 * d, 590 * d, &[d, 501 * d]).0, 955 * d);
    }
}
