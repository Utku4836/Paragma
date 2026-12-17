//! What a change reaches, said for the commands: `pg ls --changed` (what
//! changed since the last commit: callers not updated, the tests to run),
//! and by itself where a change may break something: after a command (the
//! background look, cli/look.rs), in pg run, the hooks after an edit and pg
//! finish (code/ripple.rs). What reaches one function: pg read <function>.

use super::{Context, NOT_FOUND, fail};
use crate::code::CodeIndex;
use crate::code::ripple::{self, How};
use crate::output::Budget;
use crate::state::State;
use anyhow::Result;

/// Callers listed per symbol.
const CALLERS: usize = 6;

/// What changed since the last commit and what it reaches (pg ls --changed).
pub fn changes(cx: &Context) -> Result<()> {
    let project = cx.need_project()?;
    crate::code::git::changed_ahead(cx.code_dirs(project), &cx.home);
    let Some(code) = crate::code::notes::open(&cx.home, project)? else {
        return Err(fail(NOT_FOUND, "no code folder linked to this project: pg open in the code's folder"));
    };
    let mut b = Budget::new(cx.budget);
    let all = ripple::of_changes(&code, None)?;
    let (shape, body): (Vec<_>, Vec<_>) = all.iter().partition(|r| !matches!(r.how, How::Body));
    if shape.is_empty() && body.is_empty() {
        b.add("ok changed: nothing changed since the last commit reaches other code (about one: pg read <function>)");
    } else {
        let breaking = shape.iter().filter(|r| r.breaks()).count();
        b.add(&format!(
            "ok changed: {} changed in shape ({breaking} with callers not updated), {} inside only",
            shape.len(),
            body.len()
        ));
        for r in &shape {
            for l in ripple::show(&code, r, CALLERS) {
                b.add(&l);
            }
        }
        // changed inside only: their tests are what to run
        let tested: Vec<String> = body
            .iter()
            .filter(|r| !r.tests.is_empty())
            .map(|r| {
                format!(
                    "{} ({})",
                    r.qualified,
                    r.tests.iter().take(2).map(|t| t.qualified.clone()).collect::<Vec<_>>().join(", ")
                )
            })
            .collect();
        if !tested.is_empty() {
            b.add(&format!("changed inside, with tests: {}", tested.join("; ")));
        }
        let untested: Vec<&str> = body.iter().filter(|r| r.tests.is_empty()).map(|r| r.qualified.as_str()).collect();
        if !untested.is_empty() {
            b.add(&format!("changed inside, no test reaches them: {}", untested.join(", ")));
        }
    }
    // Static reachability is not coverage. Keep historical regressions
    // separate; they can surface integration tests with no direct call edge.
    let changed = super::run::changed_files(&code);
    if !changed.is_empty() {
        let history = State::open(project)?.runs(None, 100)?;
        let past = crate::testrun::broken_by(&history, &changed);
        if !past.is_empty() {
            b.add(&format!(
                "tests that broke before with these files: {}",
                past.iter().take(CALLERS).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    print!("{}", b.out);
    Ok(())
}

/// For pg run, the hooks and pg finish: one line per change that leaves
/// callers as they were, each said once in a conversation (`always`: also
/// when said before). `only`: the files just edited.
pub fn warnings(
    project: &crate::project::Project,
    code: &CodeIndex,
    only: Option<&[(String, String)]>,
    always: bool,
) -> Vec<String> {
    let Ok(all) = ripple::of_changes(code, only) else { return Vec::new() };
    let state = State::open(project).ok();
    let mut out = Vec::new();
    for r in all.iter().filter(|r| r.breaks()) {
        let Some(line) = ripple::warning(code, r) else { continue };
        let key = format!(
            "ripple:{}:{}:{}",
            crate::state::conversation::key(),
            r.qualified,
            crate::code::parse::hash(&format!("{:?}", r.how))
        );
        if let Some(s) = &state {
            if !always && s.get(&key).is_some() {
                continue;
            }
            let _ = s.set(&key, "told");
        }
        out.push(line);
        if out.len() >= 5 {
            break;
        }
    }
    out
}
