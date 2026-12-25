//! What `pg run` remembers of test and build runs (in state.db), and what it
//! makes of a new one against the earlier runs of the same command: which
//! failures are new, which were failing already, which come and go (flaky),
//! which got fixed.

pub mod compact;
pub mod explain;
pub mod measure;
pub mod parse;
pub mod report;

/// One run of a command.
#[derive(Clone, Debug, Default)]
pub struct Run {
    pub at: i64,
    pub command: String,
    pub exit: i32,
    pub seconds: f64,
    pub failing: Vec<String>,
    pub passed: usize,
    pub errors: Vec<String>,
    /// Files changed (by git) when it ran.
    pub changed: Vec<String>,
    /// The functions changed then, each with the hash of its body:
    /// "payments/refund.go#Refund=9f3a1c2b".
    pub symbols: Vec<String>,
    /// The code it ran on: its commits and the changes on them, as one
    /// hash ("" when not known). Two runs with the same code differ only by
    /// chance: a test that fails in one and passes in the other is flaky.
    pub code: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Verdict {
    pub new: Vec<String>,
    /// Failing in this many runs in a row, this one included.
    pub already: Vec<(String, usize)>,
    pub flaky: Vec<String>,
    pub fixed: Vec<String>,
}

/// "go test ./... failed: 2 failing (TestA, TestB), 5 min ago"
pub fn describe(r: &Run) -> String {
    let when = crate::output::ago(r.at, crate::output::now());
    if r.exit == 0 {
        return format!("{} passed, {when}", r.command);
    }
    let failing = if r.failing.is_empty() {
        String::new()
    } else {
        format!(": {} failing ({})", r.failing.len(), r.failing.iter().take(3).cloned().collect::<Vec<_>>().join(", "))
    };
    format!("{} failed{failing}, {when}", r.command)
}

/// A command as its runs are kept: without the folder it changes to first,
/// its output redirections and a filter it is piped into, which do not
/// change what runs.
pub fn normalized(command: &str) -> String {
    let mut c = command.trim();
    // `cd app && go test`: the last part runs the tests
    if let Some((first, rest)) = c.split_once("&&")
        && first.trim_start().starts_with("cd ")
    {
        c = rest.trim();
    }
    if let Some((head, tail)) = c.split_once('|') {
        let filter = tail.split_whitespace().next().unwrap_or("");
        if ["head", "tail", "grep", "tee", "less", "more", "Select-Object", "Out-String", "Select-String"]
            .contains(&filter)
        {
            c = head;
        }
    }
    let words: Vec<&str> = c.split_whitespace().filter(|w| !matches!(*w, "2>&1" | "2>/dev/null" | "*>&1")).collect();
    words.join(" ")
}

/// Earlier runs looked at for flaky tests.
const FLAKY_WINDOW: usize = 6;

/// `history`: earlier runs of the same command, newest first. Runs that
/// ran no test (cut off, a build error) say nothing about one and are left
/// out. A test is flaky when it fails now and passed with the same code
/// (`Run::code`) in one of the last runs: not a change made it fail.
pub fn judge(now: &Run, history: &[Run]) -> Verdict {
    let mut v = Verdict::default();
    let ran = |r: &&Run| r.passed > 0 || !r.failing.is_empty();
    let history: Vec<&Run> = history.iter().filter(ran).collect();
    let last = history.first();
    for t in &now.failing {
        let passed_same_code = !now.code.is_empty()
            && history.iter().take(FLAKY_WINDOW).any(|r| r.code == now.code && !r.failing.contains(t));
        if passed_same_code {
            v.flaky.push(t.clone());
        } else if last.is_some_and(|r| r.failing.contains(t)) {
            let streak = 1 + history.iter().take_while(|r| r.failing.contains(t)).count();
            v.already.push((t.clone(), streak));
        } else {
            v.new.push(t.clone());
        }
    }
    if let Some(last) = last
        && (now.exit == 0 || now.passed > 0)
    {
        v.fixed = last.failing.iter().filter(|t| !now.failing.contains(t)).cloned().collect();
    }
    v
}

/// A hint, not a CI failure. Compare command wall time only when the suite
/// size is unchanged. Require a material increase beyond normal jitter, as
/// estimated by the median absolute deviation, and ignore missing timings.
pub fn slower_than_usual(now: &Run, history: &[Run]) -> Option<(f64, usize)> {
    let comparable = |r: &Run| {
        r.exit == 0
            && r.failing.is_empty()
            && r.seconds.is_finite()
            && r.seconds > 0.0
            && r.command == now.command
            && r.passed == now.passed
    };
    if now.passed == 0 || !comparable(now) {
        return None;
    }
    let mut times: Vec<f64> = history.iter().filter(|r| comparable(r)).map(|r| r.seconds).collect();
    if times.len() < 3 {
        return None;
    }
    fn median(values: &mut [f64]) -> f64 {
        values.sort_unstable_by(f64::total_cmp);
        (values[values.len() / 2] + values[(values.len() - 1) / 2]) / 2.0
    }
    let base = median(&mut times);
    for t in &mut times {
        *t = (*t - base).abs();
    }
    let margin = (4.0 * median(&mut times)).max(0.5).max(base * 0.5);
    (now.seconds > base + margin).then_some((base, times.len()))
}

/// Tests that newly broke in earlier runs while these files were changed:
/// the tests a change to them tends to break.
pub fn broken_by(runs: &[Run], files: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // runs are newest first: compare each with the run before it
    for (i, r) in runs.iter().enumerate() {
        if r.failing.is_empty() || !r.changed.iter().any(|c| files.contains(c)) {
            continue;
        }
        // Another agent's command or a compilation failure in between
        // says nothing about whether this test had already failed.
        let before =
            runs[i + 1..].iter().find(|old| old.command == r.command && (old.passed > 0 || !old.failing.is_empty()));
        for t in &r.failing {
            let new = before.is_none_or(|b| !b.failing.contains(t));
            if new && !out.contains(t) {
                out.push(t.clone());
            }
        }
    }
    out
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/testrun/mod.rs"]
mod tests;

#[cfg(test)]
mod depth_tests {
    use super::*;

    fn run(seconds: f64) -> Run {
        Run { command: "test".into(), passed: 10, seconds, ..Default::default() }
    }

    #[test]
    fn timing_needs_comparable_clean_runs_and_a_material_slowdown() {
        let history = [run(1.9), run(2.0), run(2.1), run(100.0)];
        assert_eq!(slower_than_usual(&run(4.0), &history), Some((2.05, 4)));
        assert!(slower_than_usual(&run(3.0), &history).is_none());
        assert!(slower_than_usual(&run(4.0), &history[..2]).is_none());
        assert!(slower_than_usual(&run(4.0), &[run(1.0), run(2.5), run(4.0)]).is_none());
        assert!(slower_than_usual(&Run { passed: 9, ..run(4.0) }, &history).is_none());
        assert!(slower_than_usual(&Run { exit: 1, ..run(4.0) }, &history).is_none());
        assert!(slower_than_usual(&run(f64::NAN), &history).is_none());
    }

    #[test]
    fn impact_looks_past_unrelated_commands_and_compilation_failures() {
        let current = Run { failing: vec!["new".into(), "old".into()], changed: vec!["a".into()], exit: 1, ..run(1.0) };
        let other = Run { command: "build".into(), ..run(1.0) };
        let broken = Run { exit: 1, passed: 0, ..run(1.0) };
        let earlier = Run { failing: vec!["old".into()], changed: vec!["b".into()], exit: 1, ..run(1.0) };
        assert_eq!(broken_by(&[current, other, broken, earlier], &["a".into()]), ["new"]);
    }
}
