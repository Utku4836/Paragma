//! What `pg run` remembers of test and build runs (in state.db), and what it
//! makes of a new one against the earlier runs of the same command: which
//! failures are new, which were failing already, which come and go (flaky),
//! which got fixed.

pub mod compact;
pub mod explain;
pub mod parse;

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

/// Tests that newly broke in earlier runs while these files were changed:
/// the tests a change to them tends to break.
pub fn broken_by(runs: &[Run], files: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // runs are newest first: compare each with the run before it
    for (i, r) in runs.iter().enumerate() {
        let before = runs.get(i + 1);
        if !r.changed.iter().any(|c| files.contains(c)) {
            continue;
        }
        for t in &r.failing {
            let new = before.is_none_or(|b| b.command == r.command && !b.failing.contains(t));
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
