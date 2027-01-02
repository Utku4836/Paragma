//! pg steps: the project's steps, numbered as `pg finish --done` takes them.
//!
//! ```text
//! pg steps                     the open steps (and how many are deferred)
//! pg steps --all               the done and deferred ones too
//! pg steps --defer 4,7         left for later on purpose; --resume 4 brings one back
//! pg steps --reopen 4          open a step closed by mistake again
//! pg steps --drop 4,7          take steps out of the plan
//! pg steps --edit 4 "text"     rewrite a step
//! pg steps --move 4 --after 7  step 4 comes after step 7 (--after end: last; --after none: by its number)
//! pg steps --ask-first 4       the user is asked before step 4 starts
//! ```

use super::{Context, NOT_FOUND, USAGE, fail};
use crate::index::update_note;
use crate::note::Kind;
use crate::output::{Budget, count, one_line};
use crate::project::{files, plan};
use anyhow::Result;

/// Characters of a step in the list.
const STEP: usize = 110;

#[derive(clap::Args)]
pub struct Args {
    /// The done and deferred steps too
    #[arg(long)]
    all: bool,
    /// Show steps for this Git branch or NAME, plus untagged steps. Tag a step with [branch:NAME].
    #[arg(long, value_name = "NAME", num_args = 0..=1, default_missing_value = "@", conflicts_with_all = ["take", "drop", "defer", "resume", "reopen", "done", "edit", "place", "ask_first"])]
    branch: Option<String>,
    /// Leave steps for later on purpose, by number (4,7): out of the brief's open steps until --resume
    #[arg(long, value_delimiter = ',', value_name = "NUMBERS")]
    defer: Vec<String>,
    /// Bring deferred steps back to the work now, by number
    #[arg(long, value_delimiter = ',', value_name = "NUMBERS")]
    resume: Vec<String>,
    /// Open done steps again (closed by mistake), by number
    #[arg(long, value_delimiter = ',', value_name = "NUMBERS")]
    reopen: Vec<String>,
    /// Tick off steps without a handoff (pg finish --done does it with one), by number
    #[arg(long, value_delimiter = ',', value_name = "NUMBERS")]
    done: Vec<String>,
    /// Take steps out of the plan, by number (4,7); every other step keeps its number
    #[arg(long, value_delimiter = ',', value_name = "NUMBERS", conflicts_with = "edit")]
    drop: Vec<String>,
    /// Rewrite a step, by number: pg steps --edit 4 "new text"
    #[arg(long, value_name = "NUMBER", requires = "text")]
    edit: Option<usize>,
    /// The step's new text (with --edit)
    #[arg(value_parser = super::text_value)]
    text: Vec<String>,
    /// Take a step, by number: the other conversations here see it taken until this one hands off or goes quiet
    #[arg(long, value_name = "NUMBER")]
    take: Option<usize>,
    /// Put steps elsewhere in the order, by number, with --after; no number changes
    #[arg(long = "move", value_delimiter = ',', value_name = "NUMBERS", requires = "after", conflicts_with = "edit")]
    place: Vec<String>,
    /// With --move: a step's number, "end" (after every other) or "none" (by number again)
    #[arg(long, value_name = "NUMBER", requires = "place")]
    after: Option<String>,
    /// The user is to be asked before these steps start, by number: --take stops there until --force
    #[arg(long, value_delimiter = ',', value_name = "NUMBERS", conflicts_with = "edit")]
    ask_first: Vec<String>,
    /// With --take: take it even when another conversation has it, or once the user was asked
    #[arg(long, requires = "take")]
    force: bool,
}

impl Args {
    pub(super) fn only_looks(&self) -> bool {
        !self.changes() && self.take.is_none()
    }
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    let project = cx.need_project()?;
    if !a.text.is_empty() && a.edit.is_none() {
        return Err(fail(USAGE, "a text is for --edit: pg steps --edit <number> \"new text\""));
    }
    let branch = match a.branch.as_deref() {
        Some("@") => Some(
            crate::code::git::branch(&cx.cwd)
                .ok_or_else(|| fail(USAGE, "no current Git branch here: pg steps --branch <name>"))?,
        ),
        other => other.map(str::to_string),
    };
    let state = crate::state::State::open(project)?;
    if let Some(number) = a.take {
        take(project, &state, number, a.force, &cx.cwd.to_string_lossy())?;
    }
    let mut not_there: Vec<String> = Vec::new();
    if a.changes() {
        let text = a.text.join(" ");
        if a.edit.is_some() && text.trim().is_empty() {
            return Err(fail(
                USAGE,
                "give the step's new text: pg steps --edit <number> \"new text\" (--drop takes it out)",
            ));
        }
        let defer = numbers(&a.defer, "--defer")?;
        let resume = numbers(&a.resume, "--resume")?;
        let reopen = numbers(&a.reopen, "--reopen")?;
        let done = numbers(&a.done, "--done")?;
        let mut drop = numbers(&a.drop, "--drop")?;
        let moved = numbers(&a.place, "--move")?;
        let ask_first = numbers(&a.ask_first, "--ask-first")?;
        let place = match a.after.as_deref() {
            None | Some("none") => None,
            Some("end") => Some(plan::After::End),
            Some(n) => Some(plan::After::Step(numbers(&[n.to_string()], "--after")?[0])),
        };
        let (_, (said, missed)) = update_note(project, plan::FILE, |n, exists, _| {
            if !exists {
                n.props.set_text("type", Kind::Project.as_str());
                n.props.set_text("title", project.name.clone());
            }
            let (mut said, mut missed): (Vec<String>, Vec<String>) = Default::default();
            if let Some(number) = a.edit {
                let old = number.checked_sub(1).and_then(|i| plan::steps(n).get(i).map(|s| s.text.clone()));
                let text = plan::rewritten(old.as_deref().unwrap_or_default(), &text);
                match plan::edit_number(n, number, &text) {
                    Some(_) => said.push(format!("ok step {number} rewritten")),
                    None => return Err(fail(NOT_FOUND, format!("no step {number} (pg steps --all lists them)"))),
                }
            }
            let all = plan::steps(n);
            let open = |number: usize| number.checked_sub(1).and_then(|i| all.get(i)).filter(|s| s.pending());
            if let Some(plan::After::Step(to)) = place {
                if open(to).is_none() {
                    return Err(fail(NOT_FOUND, format!("no open step {to} to come after (pg steps lists them)")));
                }
                // behind a step that waits for it: neither would ever start
                let mut at = Some(to);
                for _ in 0..all.len() {
                    let Some(now) = at else { break };
                    if moved.contains(&now) {
                        return Err(fail(USAGE, format!("step {now} would wait for itself: step {to} comes after it")));
                    }
                    at = plan::waits_for(&all, now);
                }
            }
            for (list, what) in [(&moved, "moved"), (&ask_first, "to ask the user about first")] {
                if list.is_empty() {
                    continue;
                }
                let mut changed: i64 = 0;
                for &number in list {
                    let Some(step) = open(number) else {
                        missed.push(format!("no open step {number}"));
                        continue;
                    };
                    let text =
                        if what == "moved" { plan::placed(&step.text, place) } else { plan::asking(&step.text, true) };
                    plan::edit_number(n, number, &text);
                    changed += 1;
                }
                said.extend((changed > 0).then(|| format!("ok {} {what}", count(changed, "step"))));
            }
            for (list, later, what) in [(&defer, true, "deferred"), (&resume, false, "back in the work")] {
                if list.is_empty() {
                    continue;
                }
                let mut changed: i64 = 0;
                for &number in list {
                    match plan::defer_number(n, number, later) {
                        Some(_) => changed += 1,
                        None => missed.push(format!("no step {number} that is not done")),
                    }
                }
                said.extend((changed > 0).then(|| format!("ok {} {what}", count(changed, "step"))));
            }
            if !done.is_empty() {
                let mut closed: i64 = 0;
                for &number in &done {
                    match plan::close_number(n, number) {
                        Some(_) => closed += 1,
                        None => missed.push(format!("no open step {number}")),
                    }
                }
                said.extend((closed > 0).then(|| format!("ok {} done", count(closed, "step"))));
            }
            if !reopen.is_empty() {
                let mut opened: i64 = 0;
                for &number in &reopen {
                    match plan::reopen_number(n, number) {
                        Some(_) => opened += 1,
                        None => missed.push(format!("no done step {number}")),
                    }
                }
                said.extend((opened > 0).then(|| format!("ok {} open again", count(opened, "step"))));
            }
            drop.sort_unstable();
            drop.dedup();
            let mut dropped: i64 = 0;
            for &number in &drop {
                match plan::drop_number(n, number) {
                    Some(_) => dropped += 1,
                    None => missed.push(format!("no step {number}")),
                }
            }
            if !a.drop.is_empty() {
                said.extend((dropped > 0).then(|| format!("ok {} taken out", count(dropped, "step"))));
            }
            Ok((said, missed))
        })?;
        for l in said {
            println!("{l}");
        }
        not_there = missed;
        for line in tick_notes(project, &done)? {
            println!("{line}");
        }
        // done while the last check still fails: said, the step stays closed
        if !done.is_empty()
            && let Some(run) = state.my_last_run()?.filter(|r| r.exit != 0)
        {
            println!(
                "the last check here failed: {} (exit {}); closed too early? pg steps --reopen <number>",
                crate::output::one_line(&run.command, 80),
                run.exit
            );
        }
        if let Some(line) = again(project, &done) {
            println!("{line}");
        }
    }
    let note =
        files::read_text(&project.note_file(plan::FILE)).map(|t| crate::note::Note::parse(&t)).unwrap_or_default();
    let steps = plan::steps(&note);
    let questions = super::ask::lines(project, a.all);
    if steps.is_empty() {
        println!("no steps yet: pg open --step \"...\"");
        for q in &questions {
            println!("{q}");
        }
        for line in super::perceive::news(project, &state)? {
            println!("{line}");
        }
        return all_there(&not_there);
    }
    // Filter after numbering: a branch view never renumbers another step.
    let visible: Vec<_> = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.dropped && branch.as_ref().is_none_or(|b| on_branch(&s.text, Some(b))))
        .collect();
    let open = visible.iter().filter(|(_, s)| s.open()).count();
    let deferred = visible.iter().filter(|(_, s)| s.deferred).count();
    let facts = super::perceive::facts(project, &state, false)?;
    let claims = crate::kernel::conversations::claims(&facts);
    println!(
        "steps of {}{}: {open} open, {} done{}",
        project.name,
        branch.map(|b| format!(" on {b}")).unwrap_or_default(),
        visible.iter().filter(|(_, s)| s.done).count(),
        if deferred > 0 { format!(", {deferred} deferred") } else { String::new() }
    );
    let shown: Vec<_> = visible.into_iter().filter(|(_, s)| a.all || s.open()).collect();
    let (all, mut listed, mut cut) = (shown.len(), 0, false);
    let mut b = Budget::new(cx.budget);
    for (i, s) in shown {
        let mark = if s.done {
            "x"
        } else if s.deferred {
            "~"
        } else {
            " "
        };
        let taken =
            if s.open() { crate::kernel::conversations::claim_mark(&facts, &claims, i + 1) } else { String::new() };
        let text = one_line(&s.text, STEP);
        cut |= text.len() < s.text.len();
        if !b.add(&format!("- [{mark}] {}. {text}{}{taken}", i + 1, if s.deferred { " (deferred)" } else { "" })) {
            break;
        }
        listed += 1;
    }
    print!("{}", b.out);
    if listed < all {
        println!("+{} more: pg steps{} --budget {}", all - listed, if a.all { " --all" } else { "" }, cx.budget * 3);
    }
    if cut {
        println!("(a step cut short, whole: pg read project)");
    }
    if deferred > 0 && !a.all {
        println!("(deferred ones: pg steps --all; back to the work: pg steps --resume <number>)");
    }
    if open > 0 {
        println!("(done: pg finish \"...\" --done <numbers>)");
    }
    for q in &questions {
        println!("{q}");
    }
    for line in super::perceive::news(project, &state)? {
        println!("{line}");
    }
    all_there(&not_there)
}

/// A number that is no such step is an error, said after what there is.
fn all_there(missed: &[String]) -> Result<()> {
    if missed.is_empty() {
        return Ok(());
    }
    Err(fail(NOT_FOUND, format!("{}: the numbers are those pg steps shows", missed.join("; "))))
}

/// Ticks the to-dos in the project's notes that name a closed step
/// (`- [ ] Print receipts [step:3]`): one piece of work, ticked once.
pub(super) fn tick_notes(project: &crate::project::Project, done: &[usize]) -> Result<Vec<String>> {
    let mut said = Vec::new();
    if done.is_empty() {
        return Ok(said);
    }
    let closed: Vec<String> = {
        let note =
            files::read_text(&project.note_file(plan::FILE)).map(|t| crate::note::Note::parse(&t)).unwrap_or_default();
        let steps = plan::steps(&note);
        done.iter()
            .filter(|n| n.checked_sub(1).and_then(|i| steps.get(i)).is_some_and(|s| s.done))
            .map(|n| format!("[step:{n}]"))
            .collect()
    };
    for n in crate::project::scan::notes(&project.dir) {
        let rel = n.rel.as_str();
        let text = if rel == plan::FILE { String::new() } else { files::read_text(&project.dir.join(rel))? };
        if !closed.iter().any(|t| text.contains(t.as_str())) {
            continue;
        }
        let (_, ticked) = update_note(project, rel, |note, _, _| {
            let open: Vec<usize> = crate::project::items::todos(&note.body)
                .into_iter()
                .filter(|t| !t.done && closed.iter().any(|c| t.text.contains(c.as_str())))
                .map(|t| t.number)
                .collect();
            for n in &open {
                crate::project::items::set_todo(&mut note.body, *n, true);
            }
            Ok(open.len())
        })?;
        if ticked > 0 {
            said.push(format!("ticked too: {} in {}", count(ticked as i64, "to-do"), rel.trim_end_matches(".md")));
        }
    }
    Ok(said)
}

/// The first of these steps that is work done for the third time.
fn again(project: &crate::project::Project, done: &[usize]) -> Option<String> {
    if done.is_empty() {
        return None;
    }
    let note = files::read_text(&project.note_file(plan::FILE)).map(|t| crate::note::Note::parse(&t)).ok()?;
    let steps = plan::steps(&note);
    let closed = done.iter().filter_map(|n| steps.get(n.checked_sub(1)?)).filter(|s| s.done);
    closed.into_iter().find_map(|s| super::finish::done_again(project, &s.text, false))
}

/// Plain Markdown tags work across machines, without changing the plan
/// format or requiring a database migration. Untagged steps are shared.
pub(super) fn on_branch(text: &str, branch: Option<&str>) -> bool {
    let mut tags = text
        .split_whitespace()
        .filter_map(|token| token.strip_prefix("[branch:")?.strip_suffix(']').filter(|name| !name.is_empty()))
        .peekable();
    tags.peek().is_none() || tags.any(|name| Some(name) == branch)
}

/// Takes a step for this conversation, unless another one working now has
/// it (then only with --force).
fn take(
    project: &crate::project::Project,
    state: &crate::state::State,
    number: usize,
    force: bool,
    folder: &str,
) -> Result<()> {
    let note =
        files::read_text(&project.note_file(plan::FILE)).map(|t| crate::note::Note::parse(&t)).unwrap_or_default();
    let steps = plan::steps(&note);
    let Some(step) = number.checked_sub(1).and_then(|i| steps.get(i)).filter(|s| s.open()) else {
        return Err(fail(NOT_FOUND, format!("no open step {number} (pg steps lists them)")));
    };
    let facts = super::perceive::facts(project, state, false)?;
    let claims = crate::kernel::conversations::claims(&facts);
    if claims.get(&number).is_some_and(|c| c.conversation != facts.me) && !force {
        // " (taken by shop, 5 min ago)" -> "taken by shop, 5 min ago"
        let mark = crate::kernel::conversations::claim_mark(&facts, &claims, number);
        let mark = mark.trim().trim_start_matches('(').trim_end_matches(')');
        return Err(fail(
            USAGE,
            format!("step {number} is {mark}: leave it, or take it over with pg steps --take {number} --force"),
        ));
    }
    if plan::asks_first(&step.text) && !force {
        return Err(fail(
            USAGE,
            format!(
                "the plan says to ask the user before step {number} ({}): ask, or keep the question with pg write --ask \"...\"; once they answered, pg steps --take {number} --force",
                crate::output::one_line(&step.text, 60)
            ),
        ));
    }
    // the others see who took it: where this conversation works
    state.touch_session(folder)?;
    state.record(crate::state::journal::Did::Take { step: number })?;
    println!(
        "ok step {number} is yours ({}): the other conversations here see it taken until you hand off or go quiet for an hour",
        crate::output::one_line(&step.text, 60)
    );
    Ok(())
}

/// Step numbers as given (4,7 or "4 7"); a usage error for anything else.
fn numbers(values: &[String], flag: &str) -> Result<Vec<usize>> {
    numbers_apart(values)
        .iter()
        .map(|d| {
            d.trim()
                .trim_end_matches('.')
                .parse::<usize>()
                .map_err(|_| fail(USAGE, format!("{flag} takes step numbers (pg steps), not {d:?}")))
        })
        .collect()
}

/// "1 3" as 1 and 3: PowerShell hands `--done 1,3` on as "1 3" through
/// a script (npm's pg.ps1 before Paragma rewrites it).
pub fn numbers_apart(values: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for v in values {
        let words: Vec<&str> = v.split_whitespace().collect();
        if words.len() > 1 && words.iter().all(|w| w.trim_end_matches('.').parse::<usize>().is_ok()) {
            out.extend(words.iter().map(|w| w.to_string()));
        } else {
            out.push(v.clone());
        }
    }
    out
}

impl Args {
    /// Whether it changes the plan (memory then syncs).
    pub fn changes(&self) -> bool {
        self.take.is_some()
            || !self.drop.is_empty()
            || self.edit.is_some()
            || !self.defer.is_empty()
            || !self.resume.is_empty()
            || !self.reopen.is_empty()
            || !self.done.is_empty()
            || !self.place.is_empty()
            || !self.ask_first.is_empty()
    }
}
