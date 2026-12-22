//! The errors expert: what the runs and the error records say. The known
//! fix of an error is found by the commands (cli/run.rs, the hooks); here:
//! the commands that work here (recipes), the change that fixed a failing
//! run, tests that fail by chance (flaky), fixes that did not help, and
//! errors that keep coming back (a lesson worth a skill: the agent writes
//! it, pg only counts).

use super::{Facts, Hint};
use crate::output::one_line;
use crate::state::journal::Did;
use crate::testrun::{Run, normalized};
use std::collections::{BTreeMap, BTreeSet};

/// What a command is for, from its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Purpose {
    Tests,
    Build,
    Check,
    Other,
}

pub fn purpose(command: &str) -> Purpose {
    let c = command.to_lowercase();
    let words: Vec<&str> = c.split(|ch: char| !ch.is_alphanumeric() && ch != '-' && ch != '_').collect();
    let has = |w: &[&str]| words.iter().any(|x| w.contains(x));
    if has(&["test", "tests", "pytest", "jest", "vitest", "mocha", "rspec", "phpunit", "ctest", "nextest"]) {
        Purpose::Tests
    } else if has(&[
        "clippy", "lint", "eslint", "ruff", "flake8", "mypy", "fmt", "prettier", "black", "vet", "tsc", "check",
    ]) {
        Purpose::Check
    } else if has(&["build", "compile", "make", "cmake", "msbuild", "gradle", "webpack", "vite", "bundle"]) {
        Purpose::Build
    } else {
        Purpose::Other
    }
}

/// The commands that work here, learned from `pg run`: for tests, a build
/// and checks, the one used most that passed. The next conversation runs
/// them as they are, without searching for them.
pub fn recipes(f: &Facts) -> Vec<Hint> {
    /// A command as it was used here.
    struct Used<'a> {
        command: &'a str,
        passes: usize,
        newest: i64,
        /// It ran tests (its output had them), whatever its name.
        tests: bool,
    }
    let mut seen: Vec<Used> = Vec::new();
    for r in &f.runs {
        let tests = r.passed > 0 || !r.failing.is_empty();
        match seen.iter_mut().find(|s| s.command == r.command) {
            Some(s) => {
                s.passes += usize::from(r.exit == 0);
                s.tests |= tests;
            }
            None => seen.push(Used { command: &r.command, passes: usize::from(r.exit == 0), newest: r.at, tests }),
        }
    }
    let mut best: Vec<(Purpose, &Used)> = Vec::new();
    for s in seen.iter().filter(|s| s.passes > 0) {
        // what it did tells more than its name: a script that ran tests runs the tests
        let p = if s.tests { Purpose::Tests } else { purpose(s.command) };
        if p == Purpose::Other {
            continue; // a script or an API call is not a way to run the project
        }
        match best.iter_mut().find(|b| b.0 == p) {
            Some(b) if (s.passes, s.newest) > (b.1.passes, b.1.newest) => b.1 = s,
            Some(_) => {}
            None => best.push((p, s)),
        }
    }
    if best.is_empty() {
        return Vec::new();
    }
    best.sort_by_key(|b| b.0);
    let name = |p: Purpose| match p {
        Purpose::Tests => "tests",
        Purpose::Build => "build",
        Purpose::Check => "checks",
        Purpose::Other => "other",
    };
    let parts: Vec<String> = best
        .iter()
        .map(|(p, s)| format!("{}: pg run -- {} ({}x passed)", name(*p), one_line(s.command, 80), s.passes))
        .collect();
    vec![Hint {
        key: "recipes".into(),
        weight: 40,
        text: format!("how it runs here: {}", parts.join("; ")),
        why: "commands that passed here before".into(),
    }]
}

/// The change that fixed a failing run: of the functions changed now
/// ("path#Name=hash"), those that were not changed, or changed otherwise,
/// when it failed. None when the failing run did not keep its functions
/// (an older pg): then nothing narrows it.
pub fn fix_changes(at_fail: Option<&[String]>, now: &[String]) -> Option<Vec<String>> {
    let at_fail = at_fail?;
    Some(
        now.iter()
            .filter(|s| !at_fail.contains(s))
            .map(|s| s.rsplit_once('=').map(|(name, _)| name).unwrap_or(s).to_string())
            .collect(),
    )
}

/// Conversations a known error is shown in before it is said to keep
/// coming back.
pub const REPEAT_AFTER: usize = 3;
/// Runs of a command looked at for a flaky test.
pub const FLAKY_RUNS: usize = 10;
/// Failures of a test among those before it is called flaky.
pub const FLAKY_FAILS: usize = 2;

/// A known error that keeps coming back.
#[derive(Clone, Debug, PartialEq)]
pub struct Repeat {
    pub error: String,
    /// The conversations its fix was shown in.
    pub conversations: usize,
}

/// Errors whose known fix was shown in `REPEAT_AFTER` conversations or
/// more: the same mistake made again and again, a lesson the agent may keep
/// as a skill. pg counts; what the lesson is, the agent says. `cited`: the
/// errors a skill or a rule names already ("from e12"): kept, not said.
pub fn repeats(f: &Facts, cited: &[String]) -> Vec<Repeat> {
    let mut by: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for e in &f.journal {
        if let Did::FixShown { id, .. } = &e.did {
            by.entry(id.as_str()).or_default().insert(e.conversation.as_str());
        }
    }
    by.into_iter()
        .filter(|(id, convs)| convs.len() >= REPEAT_AFTER && !cited.iter().any(|c| c == id))
        .map(|(id, convs)| Repeat { error: id.to_string(), conversations: convs.len() })
        .collect()
}

/// The errors a text names as where it came from: "from e12".
pub fn cited(text: &str) -> Vec<String> {
    text.split("from ")
        .skip(1)
        .filter_map(|r| {
            let id: String = r.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            (id.len() > 1 && id.starts_with('e') && id[1..].chars().all(|c| c.is_ascii_digit())).then_some(id)
        })
        .collect()
}

/// What is said of an error that keeps coming back: the count, and where a
/// lesson goes (the project's skills folder, naming the error so it is not
/// said again).
pub fn repeat_line(r: &Repeat, project: &str) -> String {
    format!(
        "{} keeps coming back ({} conversations): once the fix is checked, keep the lesson as a skill, without asking, and tell the user in one line: pg write {project}-skills/<topic>/<name> \"When: it happens. Steps: the fix, the trap (from {})\"",
        r.error, r.conversations, r.error
    )
}

/// A test that failed and passed with the same code.
#[derive(Clone, Debug, PartialEq)]
pub struct Flaky {
    pub test: String,
    pub command: String,
    pub fails: usize,
    pub runs: usize,
}

/// Tests that failed and passed with the same code (the same commit and
/// the same changes, `Run::code`), among the last `FLAKY_RUNS` runs of a
/// command, failing `FLAKY_FAILS` times or more: not a change of the code
/// made them fail. `runs`: newest first.
pub fn flaky(runs: &[Run]) -> Vec<Flaky> {
    let mut by: BTreeMap<String, Vec<&Run>> = BTreeMap::new();
    for r in runs {
        let list = by.entry(normalized(&r.command)).or_default();
        if list.len() < FLAKY_RUNS {
            list.push(r);
        }
    }
    let mut out = Vec::new();
    for (command, list) in by {
        // A build failure and an unknown revision say nothing about
        // whether the same test also passed with this code. Pool only
        // failures that have a clean test run at their own revision.
        let mut passed = BTreeMap::<&str, usize>::new();
        let mut failures = BTreeMap::<&str, BTreeMap<&str, usize>>::new();
        for r in &list {
            if !r.code.is_empty() && r.exit == 0 && r.passed > 0 && r.failing.is_empty() {
                *passed.entry(&r.code).or_default() += 1;
            }
            let mut unique = BTreeSet::new();
            for t in &r.failing {
                if unique.insert(t) {
                    *failures.entry(t).or_default().entry(&r.code).or_default() += 1;
                }
            }
        }
        for (t, revisions) in failures {
            let (mut comparable, mut passes) = (0, 0);
            for (code, count) in &revisions {
                if let Some(clean) = passed.get(code) {
                    comparable += count;
                    passes += clean;
                }
            }
            // A single failure is never enough, even in a short window.
            // Require the 95% lower bound on failures to exceed 5% too.
            // Keep the displayed counts over the original command window.
            if comparable >= FLAKY_FAILS && super::adapt::wilson(comparable, comparable + passes).0 > 0.05 {
                out.push(Flaky {
                    test: t.to_string(),
                    command: command.clone(),
                    fails: revisions.values().sum(),
                    runs: list.len(),
                });
            }
        }
    }
    out
}

fn ran_tests(r: &Run) -> bool {
    r.passed > 0 || !r.failing.is_empty()
}

/// The line for a flaky test's draft record (its "error").
pub fn flaky_line(f: &Flaky) -> String {
    format!("flaky test: {} ({})", f.test, crate::output::flat(&f.command, 80))
}

/// The dated line a fix that did not help gets on its record.
pub fn outcome_line(date: &str, command: &str, tests: &[String]) -> String {
    let shown: Vec<&str> = tests.iter().take(3).map(String::as_str).collect();
    let more = tests.len().saturating_sub(3);
    format!(
        "- {date}: did not help: {}{} still failing at the handoff ({}) (written by pg)",
        shown.join(", "),
        if more > 0 { format!(" +{more}") } else { String::new() },
        // the command named, not written out (a script can be pages long)
        crate::output::flat(command, 80)
    )
}

/// The heading of the project note's section pg keeps the recipes in.
pub const RECIPE_SECTION: &str = "How it runs";

/// The recipes section: for tests, a build and checks, the command used
/// most that passed (as `recipes` says them), one line each. None when
/// nothing passed yet.
pub fn recipe_section(f: &Facts) -> Option<String> {
    let mut seen: Vec<(&str, usize, i64, bool)> = Vec::new(); // command, passes, newest, ran tests
    for r in &f.runs {
        match seen.iter_mut().find(|s| s.0 == r.command) {
            Some(s) => {
                s.1 += usize::from(r.exit == 0);
                s.3 |= ran_tests(r);
            }
            None => seen.push((&r.command, usize::from(r.exit == 0), r.at, ran_tests(r))),
        }
    }
    let mut best: Vec<(Purpose, &str, usize, i64)> = Vec::new();
    for (command, passes, newest, tests) in seen.into_iter().filter(|s| s.1 > 0) {
        let p = if tests { Purpose::Tests } else { purpose(command) };
        if p == Purpose::Other {
            continue;
        }
        match best.iter_mut().find(|b| b.0 == p) {
            Some(b) if (passes, newest) > (b.2, b.3) => *b = (p, command, passes, newest),
            Some(_) => {}
            None => best.push((p, command, passes, newest)),
        }
    }
    if best.is_empty() {
        return None;
    }
    best.sort_by_key(|b| b.0);
    let lines: Vec<String> = best
        .iter()
        .map(|(p, c, _, _)| {
            let what = match p {
                Purpose::Tests => "Tests",
                Purpose::Build => "Build",
                Purpose::Check => "Checks",
                Purpose::Other => "Other",
            };
            format!("- {what}: `{c}`")
        })
        .collect();
    Some(format!("{}\n(kept by pg from the commands that passed here)", lines.join("\n")))
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/kernel/errors.rs"]
mod tests;

#[cfg(test)]
mod flaky_tests {
    use super::*;

    fn sample(code: &str, fail: bool) -> Run {
        Run {
            command: "go test".into(),
            code: code.into(),
            exit: i32::from(fail),
            failing: if fail { vec!["TestA".into(), "TestA".into()] } else { vec![] },
            passed: usize::from(!fail),
            ..Run::default()
        }
    }

    #[test]
    fn unrelated_failures_do_not_make_a_draft() {
        let f = sample("a", true);
        let p = sample("a", false);
        let other = sample("b", true);
        assert!(flaky(&[f.clone(), p.clone(), other.clone()]).is_empty());
        assert!(flaky(&[f.clone(), p.clone(), sample("", true)]).is_empty());
        let hits = flaky(&[f, p, other, sample("b", false)]);
        assert_eq!(hits, [Flaky { test: "TestA".into(), command: "go test".into(), fails: 2, runs: 4 }]);
    }

    #[test]
    fn same_code_pass_must_actually_run_tests() {
        let empty = Run { command: "go test".into(), code: "a".into(), ..Run::default() };
        let mut history = vec![sample("a", true), sample("a", true), empty];
        assert!(flaky(&history).is_empty());
        history.extend(vec![sample("a", false); 8]);
        assert_eq!(flaky(&history)[0].runs, FLAKY_RUNS);
        history[..FLAKY_RUNS].fill(sample("a", true));
        assert!(flaky(&history).is_empty());
    }
}
