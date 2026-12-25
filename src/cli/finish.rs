//! pg finish: end this conversation's work on the project.
//!
//! ```text
//! pg finish "Client done, refunds next. Tests pass." --done 1,2 --left "Move refunds to the client"
//! ```
//!
//! Ticks off the steps it is told are done (by their number in the brief),
//! adds the steps left for later, and writes this conversation's handoff on
//! top of the project note: the summary, and what it wrote to memory, the
//! code it changed and how its last test run went. Each conversation has
//! its own handoff: finishing again replaces it, and no other one.
//!
//! It also shows the notes about the changed code (and about the code that
//! calls it or that it calls): the rules to check the change against.

use super::{Context, USAGE, fail};
use crate::code::notes::{CodeNotes, Linked};
use crate::code::{CodeIndex, work};
use crate::index::Index;
use crate::index::update_note;
use crate::note::Kind;
use crate::output::{count, date_time, now, one_line};
use crate::project::{Project, files, plan};
use crate::record::upkeep;
use crate::state::State;
use crate::testrun;
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {
    /// What was done, and what the next conversation should know
    #[arg(value_parser = super::text_value)]
    summary: Vec<String>,

    /// The steps done: their numbers (1,3; pg steps lists them), words only that step has, or all
    #[arg(long, value_delimiter = ',', value_name = "STEPS")]
    done: Vec<String>,

    /// Before closing steps, require a passing test run on this checkout in
    /// this conversation; reject stale results and steps tagged for other branches.
    #[arg(long, requires = "done")]
    check: bool,

    /// A step left for later (repeat for more)
    #[arg(long = "left", value_name = "STEP", allow_hyphen_values = true)]
    left: Vec<String>,
}

/// The step numbers after `--done`'s own value, before the next flag: given
/// apart (`--done 3 4 5`), the shell makes them separate words.
pub fn numbers_after_done(args: &[String]) -> Vec<String> {
    let Some(at) = args.iter().position(|a| a == "--done") else { return Vec::new() };
    args.iter()
        .skip(at + 2)
        .take_while(|a| !a.starts_with('-') && a.trim_end_matches([',', '.']).parse::<usize>().is_ok())
        .cloned()
        .collect()
}

/// Ids of written notes listed in a handoff.
const WRITTEN_SHOWN: usize = 10;
/// Changed symbols named in a handoff.
const CHANGED_SHOWN: usize = 8;
/// Notes about the changed code listed.
const NOTES_SHOWN: usize = 8;
/// Changed symbols whose callers and calls are looked at for such notes.
const NEAR_LOOKED: usize = 60;

pub fn run(cx: &Context, mut a: Args) -> Result<()> {
    let project = cx.need_project()?;
    // `--done 3 4 5`: the shell gives 4 and 5 as words of the summary
    for n in numbers_after_done(&std::env::args().collect::<Vec<_>>()) {
        if let Some(i) = a.summary.iter().rposition(|w| *w == n) {
            a.summary.remove(i);
            a.done.push(n.trim_end_matches([',', '.']).to_string());
        }
    }
    let mut summary = a.summary.join(" ").trim().to_string();
    let warning = super::mask_all(std::iter::once(&mut summary).chain(a.left.iter_mut()));
    if summary.is_empty() {
        return Err(fail(USAGE, "say what was done: pg finish \"what was done; what is next\""));
    }
    let state = State::open(project)?;
    let last_finish = state.my_last("finish").unwrap_or(0);
    // the steps this conversation took: those it leaves open are named in
    // its handoff as worked on, and asked about (cli/act.rs)
    let taken = super::act::taken_open(project, &state, last_finish)?;
    crate::code::git::changed_ahead(cx.code_dirs(project), &cx.home);
    let code = crate::code::notes::open(&cx.home, project)?;
    let changes = match &code {
        Some(c) => work::changed(c)?,
        None => Vec::new(),
    };
    let last_run = state.my_last_run()?;
    let tested = if a.check {
        let run = last_run.as_ref().ok_or_else(|| {
            fail(USAGE, "no test result in this conversation since the last handoff: pg run -- <tests>")
        })?;
        if run.exit != 0 || run.passed == 0 || !run.failing.is_empty() {
            return Err(fail(USAGE, "the last run did not show passing tests: pg run -- <tests>"));
        }
        if !run.code.starts_with(super::run::CHECKED) {
            return Err(unverified_code());
        }
        Some(run.code.as_str())
    } else {
        None
    };
    // a change that left callers as they were: in the handoff too
    let ripples = code.as_ref().map(|c| super::ripple::warnings(project, c, None, true)).unwrap_or_default();
    let work = super::open::work_folder(cx, &project.name);
    let folder = work.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    let heading = if folder.is_empty() { date_time(now()) } else { format!("{} · {folder}", date_time(now())) };
    // this conversation's earlier handoff, replaced by this one
    let mine = format!("handoff:{}", crate::state::conversation::key());
    let earlier = state.get(&mine);
    // a handoff that replaces this conversation's last one tells all since the one before
    let events = state.my_events(usize::from(earlier.is_some()))?;
    let mut written: Vec<&str> = Vec::new();
    for e in events.iter().filter(|e| e.action == "write") {
        let id = e.detail.split(' ').next().unwrap_or("");
        if !id.is_empty() && !written.contains(&id) {
            written.push(id);
        }
    }
    let (_, (closed, left, open, missed, named, worked)) = update_note(project, plan::FILE, |n, exists, _| {
        if !exists {
            n.props.set_text("type", Kind::Project.as_str());
            n.props.set_text("title", project.name.clone());
        }
        let mut closed = 0;
        let done_before: Vec<bool> = plan::steps(n).iter().map(|s| s.done).collect();
        // what --done named that closed nothing, and why
        let mut missed = Vec::new();
        for d in super::steps::numbers_apart(&a.done).iter().map(|d| d.trim()).filter(|d| !d.is_empty()) {
            if d.eq_ignore_ascii_case("all") {
                let open: Vec<String> = plan::steps(n).into_iter().filter(|s| s.open()).map(|s| s.text).collect();
                closed += open.iter().filter(|s| plan::close_step(n, s)).count();
            } else if let Ok(number) = d.trim_end_matches('.').parse::<usize>() {
                match plan::close_number(n, number) {
                    Some(_) => closed += 1,
                    None => missed.push(format!("{number}: no open step has that number")),
                }
            } else if plan::close_step(n, d) {
                closed += 1;
            } else {
                match plan::close_part(n, d) {
                    Ok(_) => closed += 1,
                    Err(0) => missed.push(format!("{:?}: no open step has those words", one_line(d, 40))),
                    Err(k) => missed.push(format!("{:?}: {k} open steps have those words", one_line(d, 40))),
                }
            }
        }
        let left = a
            .left
            .iter()
            .filter(|s| plan::add_step(n, s) || plan::steps(n).iter().any(|x| !x.done && x.text == plan::one_line(s)))
            .count();
        let mut text = summary.clone();
        // the steps it took and leaves open: the next one knows they were begun
        let worked: Vec<String> = taken
            .iter()
            .filter(|(k, _)| plan::steps(n).get(k - 1).is_some_and(|s| s.open()))
            .map(|(k, t)| format!("{k}. {}", one_line(t, 60)))
            .collect();
        if !worked.is_empty() {
            text.push_str(&format!("\nWorked on, still open: {}", worked.join("; ")));
        }
        if !written.is_empty() {
            let more = written.len().saturating_sub(WRITTEN_SHOWN);
            let list = written.iter().take(WRITTEN_SHOWN).copied().collect::<Vec<_>>().join(", ");
            text.push_str(&format!(
                "\nWritten to memory: {list}{}",
                if more > 0 { format!(" (+{more})") } else { String::new() }
            ));
        }
        if let Some(c) = &code
            && !changes.is_empty()
        {
            text.push_str(&format!("\nChanged: {}", list(c, &changes)));
        }
        if !ripples.is_empty() {
            text.push_str(&format!("\nLeft as they were after a change: {}", ripples.join("; ")));
        }
        if let Some(r) = &last_run {
            text.push_str(&format!("\nTests: {}", testrun::describe(r)));
        }
        plan::add_handoff(n, &heading, &text, earlier.as_deref());
        let steps = plan::steps(n);
        let open: Vec<String> =
            plan::in_order(&steps).into_iter().map(|(n, s)| format!("{n}. {}", one_line(&s.text, 60))).collect();
        // what was closed, by number and text: a wrong one is seen at once
        let named: Vec<String> = plan::steps(n)
            .iter()
            .enumerate()
            .filter(|(i, s)| s.done && !done_before.get(*i).copied().unwrap_or(false))
            .map(|(i, s)| format!("{}. {}", i + 1, one_line(&s.text, 70)))
            .collect();
        // update_note writes only on success; invalid or mixed-branch
        // selections must not close a subset of the requested steps.
        if let Some(tested) = tested {
            let checked = super::run::checkout_state(cx).filter(|s| s.code == tested).ok_or_else(unverified_code)?;
            if closed == 0 || !missed.is_empty() {
                return Err(fail(USAGE, "could not identify every open step: see pg steps --all"));
            }
            for (i, step) in steps.iter().enumerate() {
                if step.done
                    && done_before.get(i) == Some(&false)
                    && !super::steps::on_branch(&step.text, checked.branch.as_deref())
                {
                    return Err(fail(USAGE, format!("step {} is tagged for a different branch", i + 1)));
                }
            }
        }
        Ok((closed, left, open, missed, named, worked))
    })?;
    state.set(&mine, &heading)?;
    // fixes shown whose tests still fail did not help (state/outcome.rs):
    // a line on each record (cli/act.rs)
    let not_helped = state.outcomes_at_handoff()?;
    let before = super::perceive::facts(project, &state, false)?;
    super::act::outcome_lines(project, &state, &before, &not_helped)?;
    // the commands that passed, kept in the project note
    super::act::keep_recipes(project, &state, &before)?;
    state.record(crate::state::journal::Did::Finish { summary: summary.lines().next().unwrap_or("").to_string() })?;

    let mut out = format!("ok {}: {} closed", project.name, count(closed as i64, "step"));
    if left > 0 {
        out.push_str(&format!(", {} left open", count(left as i64, "step")));
    }
    out.push_str(if earlier.is_some() { ", handoff replaced" } else { ", handoff saved" });
    println!("{out}");
    if !named.is_empty() {
        println!("closed: {} (a wrong one: pg steps --reopen <number>)", named.join("; "));
    }
    let closed_numbers: Vec<usize> = named.iter().filter_map(|n| n.split('.').next()?.trim().parse().ok()).collect();
    for line in super::steps::tick_notes(project, &closed_numbers)? {
        println!("{line}");
    }
    if !worked.is_empty() {
        let numbers: Vec<&str> = worked.iter().filter_map(|w| w.split('.').next()).collect();
        println!(
            "you took these and they are still open: {} (the handoff says you worked on them); done? pg finish again with --done {}",
            worked.join("; "),
            numbers.join(",")
        );
    }
    for m in &missed {
        println!("not closed: {m} (pg steps lists them with their numbers)");
    }
    if !open.is_empty() {
        let more = open.len().saturating_sub(5);
        println!(
            "open steps: {}{} (a done one: pg finish again with --done <number>; it replaces this handoff)",
            open.iter().take(5).cloned().collect::<Vec<_>>().join("; "),
            if more > 0 { format!("; +{more}: pg steps") } else { String::new() }
        );
    }
    if let Some(w) = warning {
        println!("{w}");
    }
    if let Some(line) = done_again(project, &summary, true) {
        println!("{line}");
    }
    // a handoff without what is next (kernel/watch.rs)
    if crate::kernel::gate::may_say("thin-handoff")
        && let Some(h) = crate::kernel::conversations::thin_handoff(&summary, open.len())
    {
        println!("{}", h.text);
    }
    if let Some(c) = &code
        && !changes.is_empty()
    {
        println!("changed: {}", list(c, &changes));
        let about = notes_about(c, &Index::open(project)?, &changes)?;
        if !about.is_empty() {
            println!("check the change against:");
            for (l, via) in about.iter().take(NOTES_SHOWN) {
                println!("{} {}: {}{via}", l.id, l.kind.as_str(), one_line(&l.text, 90));
            }
        }
    }
    if !ripples.is_empty() {
        println!("not updated after a change (finish it, or say so in the handoff):");
        for r in &ripples {
            println!("{r}");
        }
    }
    match &last_run {
        Some(r) => println!("tests: {}", testrun::describe(r)),
        None if !changes.is_empty() => println!("tests: not run in this conversation (pg run -- <test command>)"),
        None => {}
    }
    // errors this conversation fixed that memory still has no fix for
    let index = Index::open(project)?;
    for line in state.my_targets_since("fixed", last_finish)? {
        if super::run::known(&index, project, &line)?.is_none() {
            println!(
                "fixed here, not in memory: pg write --error {:?} --cause \"...\" --fix \"...\"",
                one_line(&line, 120)
            );
        }
    }
    for line in upkeep::daily(project, &state)? {
        println!("{line}");
    }
    // what the last sleep found to tidy, once a conversation; then the
    // next sleep looks over the memory again, in the background
    for line in super::perceive::news(project, &state)? {
        println!("{line}");
    }
    let facts = super::perceive::facts(project, &state, false)?;
    let hints = crate::kernel::finish_hints(&facts, 120);
    for h in &hints {
        println!("{}", h.text);
    }
    state.say(&hints.iter().map(|h| h.key.clone()).collect::<Vec<_>>())?;
    super::sleep::start(cx, project);
    Ok(())
}

fn unverified_code() -> anyhow::Error {
    fail(USAGE, "code changed or no verified Git snapshot is available: rerun pg run -- <tests> in the linked checkout")
}

fn list(code: &CodeIndex, changes: &[work::Change]) -> String {
    let more = changes.len().saturating_sub(CHANGED_SHOWN);
    let shown: Vec<String> = changes.iter().take(CHANGED_SHOWN).map(|c| c.show(code)).collect();
    format!("{}{}", shown.join(", "), if more > 0 { format!(" (+{more})") } else { String::new() })
}

/// The notes about the changed code, then about the code one call away
/// (its callers and what it calls), each once.
fn notes_about(code: &CodeIndex, index: &Index, changes: &[work::Change]) -> anyhow::Result<Vec<(Linked, String)>> {
    let notes = CodeNotes::load(index)?;
    let mut out: Vec<(Linked, String)> = Vec::new();
    let add = |out: &mut Vec<(Linked, String)>, l: &Linked, via: String| {
        if !out.iter().any(|(x, _)| x.id == l.id) {
            out.push((l.clone(), via));
        }
    };
    for c in changes {
        for l in notes.about(&c.path, c.symbol.as_ref().map(|s| s.qualified.as_str())) {
            add(&mut out, l, String::new());
        }
    }
    // only the first few are shown, and a change to hundreds of functions is
    // not asked about one by one
    for c in changes.iter().take(NEAR_LOOKED) {
        if notes.is_empty() || out.len() >= NOTES_SHOWN {
            break;
        }
        let Some(s) = &c.symbol else { continue };
        let mut near = code.callers(&s.name)?;
        for call in s.calls.iter().take(20) {
            near.extend(code.named(call)?);
        }
        for n in near {
            for l in notes.about(&n.path, Some(&n.qualified)) {
                add(&mut out, l, format!(" (via {})", n.qualified));
            }
        }
    }
    Ok(out)
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/finish.rs"]
mod tests;

/// Handoffs this close in meaning tell of the same kind of work.
const SAME_WORK: f32 = 0.72;
/// Earlier ones before it is worth a skill.
const DONE_BEFORE: usize = 2;
/// Handoffs looked back on.
const HANDOFFS: usize = 40;

/// Done steps looked back on.
const STEPS: usize = 1000;

/// The same kind of work for the third time, by the handoffs and the steps
/// done, and no skill for it: the agent writes down how it is done, or, with
/// one close to it, brings that up to date (said at a handoff only).
pub(super) fn done_again(project: &Project, summary: &str, handoff: bool) -> Option<String> {
    let note = files::read_text(&project.note_file(plan::FILE)).map(|t| crate::note::Note::parse(&t)).ok()?;
    let said = |t: &str| one_line(t.split(';').next().unwrap_or(t).lines().next().unwrap_or(""), 200);
    let mine = said(summary);
    let mut texts = vec![mine.clone()];
    texts.extend(
        plan::handoffs(&note)
            .into_iter()
            .skip(usize::from(handoff)) // the one just written
            .filter(|h| !h.heading.ends_with("(written by pg)"))
            .take(HANDOFFS)
            .map(|h| said(&h.text)),
    );
    // a handoff tells of steps too: each kind is compared with its own, so
    // that one piece of work does not count twice
    if !handoff {
        texts.truncate(1);
        let steps = plan::steps(&note);
        texts.extend(steps.iter().rev().filter(|s| s.done && said(&s.text) != mine).take(STEPS).map(|s| said(&s.text)));
    }
    let index = crate::index::Index::open(project).ok()?;
    let vectors = crate::embed::store::vectors(&index.db, &texts).ok()?;
    let (me, before) = vectors.split_first()?;
    let times = before.iter().filter(|v| crate::embed::similarity(me, v) >= SAME_WORK).count();
    if times < DONE_BEFORE {
        return None;
    }
    let own = crate::project::skills::list(project);
    let about: Vec<String> = own.iter().map(|s| s.about.clone()).collect();
    let near = crate::embed::store::vectors(&index.db, &about).ok()?;
    let best = own
        .iter()
        .zip(&near)
        .map(|(s, v)| (s, crate::embed::similarity(me, v)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .filter(|(_, close)| *close >= 0.42);
    if best.is_some() && !handoff {
        return None;
    }
    Some(match best {
        Some((skill, _)) => format!(
            "work like this was done {times} times before; its skill is {}: bring it up to date if a step changed (pg skill {})",
            skill.path, skill.path
        ),
        None => format!(
            "work like this was done {times} times before and has no skill: if it goes the same way each time, write it as one now, without asking, and tell the user in one line: pg write {}/<topic>/<name> \"When: ... Not when: ... Steps: ... Check: ...\"",
            crate::project::skills::folder(project)
        ),
    })
}
