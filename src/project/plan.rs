//! The project note (`project.md`): what the work is for, its steps and
//! what each conversation handed over to the next.
//!
//! ```text
//! ---
//! id: p1
//! type: project
//! title: shop
//! ---
//! ## Goal
//! Refunds through the new provider.
//!
//! ## Steps
//! - [x] Add the provider client
//! - [ ] Move refunds to it
//!
//! ## Handoffs
//! ### 2026-11-01 14:10Z · shop-api
//! Client done, refunds next. Tests pass.
//! ```

use crate::note::Note;

/// The project note's path in the project.
pub const FILE: &str = "project.md";

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub done: bool,
    /// Left for later on purpose (`- [~]`): not done, not in the work now.
    pub deferred: bool,
    /// Taken out of the plan (`- [-]`): kept in the note so that no other
    /// step's number changes, shown nowhere.
    pub dropped: bool,
    pub text: String,
}

impl Step {
    /// To be done now: neither done, deferred nor taken out.
    pub fn open(&self) -> bool {
        !self.done && !self.deferred && !self.dropped
    }

    /// Not done and not taken out: open or deferred.
    pub fn pending(&self) -> bool {
        !self.done && !self.dropped
    }
}

/// The version a step names at its start ("0.7.8 …", "0.7.8-0.7.9 …",
/// "0.7.x …"): its numbers, an x after every number.
pub fn version(text: &str) -> Option<Vec<u32>> {
    let first = text.trim().split(|c: char| c.is_whitespace() || c == ':' || c == ',' || c == ';').next()?;
    let first = first.split('-').next()?;
    // "v1.6" as tags are written
    let first = first.strip_prefix(['v', 'V']).unwrap_or(first);
    let parts: Vec<&str> = first.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    parts.iter().map(|p| if *p == "x" { Some(u32::MAX) } else { p.parse().ok() }).collect()
}

/// The version a step names, as written ("0.7.8" of "0.7.8-0.7.9 …").
pub fn version_name(text: &str) -> Option<String> {
    version(text)?;
    let first = text.trim().split(|c: char| c.is_whitespace() || c == ':' || c == ',' || c == ';').next()?;
    first.split('-').next().map(str::to_string)
}

/// The open steps, numbered from 1 as pg steps numbers them, in the order
/// of the work: the nearest version's first, then by number; the steps
/// that name no version after them.
pub fn in_order(steps: &[Step]) -> Vec<(usize, &Step)> {
    let latest = latest_done(steps);
    let mut open: Vec<(usize, &Step)> =
        steps.iter().enumerate().filter(|(_, s)| s.open()).map(|(i, s)| (i + 1, s)).collect();
    open.sort_by_key(|(n, s)| {
        let v = version(&s.text);
        // the versions from the one worked on last; steps an earlier version
        // left open after them; the ones that name no version last
        let group = match &v {
            None => 2,
            Some(v) if latest.as_ref().is_some_and(|l| v < l) => 1,
            Some(_) => 0,
        };
        (group, v.unwrap_or_default(), *n)
    });
    // then what the plan itself says: a step tagged [after:7] behind step 7
    // while that is open, [after:end] behind all that are not
    let (mut out, mut wait): (Vec<_>, Vec<_>) = open.into_iter().partition(|(_, s)| after(&s.text).is_none());
    while !wait.is_empty() {
        let open = |n: usize, list: &[(usize, &Step)]| list.iter().any(|(m, _)| *m == n);
        // the first whose turn it is; one that waits for itself in a circle
        // is taken as it stands
        let ready = |(n, s): &(usize, &Step)| match after(&s.text) {
            Some(After::Step(m)) => m == *n || !open(m, &wait),
            _ => !wait.iter().any(|(_, s)| matches!(after(&s.text), Some(After::Step(_)))),
        };
        let i = wait.iter().position(ready).unwrap_or(0);
        let next = wait.remove(i);
        let at = match after(&next.1.text) {
            Some(After::Step(m)) => match out.iter().position(|(n, _)| *n == m) {
                // behind it, and behind those already waiting for it
                Some(p) => {
                    let same = |s: &Step| after(&s.text) == Some(After::Step(m));
                    p + 1 + out[p + 1..].iter().take_while(|(_, s)| same(s)).count()
                }
                // done or taken out: nothing to wait for any more
                None => out.iter().position(|(n, _)| *n > next.0).unwrap_or(out.len()),
            },
            _ => out.len(),
        };
        out.insert(at, next);
    }
    out
}

/// What a step waits for, by its tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    Step(usize),
    /// Every other step.
    End,
}

/// The value of a tag in a step's text: [after:7], [branch:main].
fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.split_whitespace()
        .find_map(|t| t.strip_prefix('[')?.strip_suffix(']')?.strip_prefix(name)?.strip_prefix(':'))
        .filter(|v| !v.is_empty())
}

pub fn after(text: &str) -> Option<After> {
    match tag(text, "after")? {
        "end" => Some(After::End),
        n => n.parse().ok().map(After::Step),
    }
}

/// The tag of a step the user is asked about before it starts.
pub const ASK_FIRST: &str = "[ask-first]";

pub fn asks_first(text: &str) -> bool {
    text.split_whitespace().any(|t| t == ASK_FIRST)
}

/// The open step this one waits for, if any.
pub fn waits_for(steps: &[Step], n: usize) -> Option<usize> {
    let step = steps.get(n.checked_sub(1)?)?;
    match after(&step.text)? {
        After::Step(m) if m != n => steps.get(m.checked_sub(1)?).filter(|s| s.open()).map(|_| m),
        _ => None,
    }
}

/// A step's text with its place in the order: `None` takes the tag out.
pub fn placed(text: &str, place: Option<After>) -> String {
    let mut words: Vec<String> = text.split(' ').filter(|w| after(w).is_none()).map(str::to_string).collect();
    match place {
        Some(After::Step(n)) => words.push(format!("[after:{n}]")),
        Some(After::End) => words.push("[after:end]".into()),
        None => {}
    }
    words.join(" ")
}

/// A rewritten step keeps its place and its stop, unless the new text says
/// otherwise.
pub fn rewritten(old: &str, new: &str) -> String {
    let mut text = new.trim().to_string();
    if after(new).is_none() {
        text = placed(&text, after(old));
    }
    if asks_first(old) { asking(&text, true) } else { text }
}

/// A step's text with or without the tag to ask first.
pub fn asking(text: &str, on: bool) -> String {
    let bare = text.split(' ').filter(|w| *w != ASK_FIRST).collect::<Vec<_>>().join(" ");
    if on { format!("{bare} {ASK_FIRST}") } else { bare }
}

/// The version the work is at: the one the last step done names (steps
/// are added in order; an old plan's other numbering, a "2.8" done long
/// ago, does not count over it).
pub fn latest_done(steps: &[Step]) -> Option<Vec<u32>> {
    steps.iter().rev().filter(|s| s.done).find_map(|s| version(&s.text))
}

/// A question that waits on the user: `- [ ] question`, answered
/// `- [x] question → answer`.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub text: String,
    pub answer: Option<String>,
}

/// "1. Products" as a step's text: its own number would show twice next
/// to the one pg gives it. "2. sürüm" is another thing: a number with a
/// small letter after it is an ordinal, part of the text.
fn without_number(text: &str) -> &str {
    let t = text.trim();
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return t;
    }
    let rest = &t[digits..];
    match rest.strip_prefix(['.', ')']) {
        Some(r) if r.starts_with(' ') && !r.trim_start().starts_with(char::is_lowercase) => r.trim_start(),
        _ => t,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Handoff {
    /// "2026-11-01 14:10Z · shop-api"
    pub heading: String,
    pub text: String,
}

pub fn goal(note: &Note) -> String {
    note.section("Goal").unwrap_or_default()
}

pub fn set_goal(note: &mut Note, goal: &str) {
    note.set_section("Goal", goal);
    note.props.set_text("goal_set", crate::output::date_time(crate::output::now()));
}

/// When the goal was written, if that was kept (goals before 1.7: no).
pub fn goal_set(note: &Note) -> Option<i64> {
    let set = note.props.text("goal_set")?;
    let minutes = |t: &str| Some(t.get(..2)?.parse::<i64>().ok()? * 60 + t.get(3..5)?.parse::<i64>().ok()?);
    let day = crate::output::parse_date(set)?;
    Some(day + set.get(11..).and_then(minutes).unwrap_or(0) * 60)
}

/// A step or a question as the one line it is kept on.
pub(crate) fn one_line(text: &str) -> String {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

fn step_line(line: &str) -> Option<Step> {
    let l = line.trim_start();
    let (done, deferred, dropped, text) = if let Some(t) = l.strip_prefix("- [ ] ") {
        (false, false, false, t)
    } else if let Some(t) = l.strip_prefix("- [~] ") {
        (false, true, false, t)
    } else if let Some(t) = l.strip_prefix("- [-] ") {
        (false, false, true, t)
    } else {
        (true, false, false, l.strip_prefix("- [x] ").or_else(|| l.strip_prefix("- [X] "))?)
    };
    Some(Step { done, deferred, dropped, text: text.trim().to_string() })
}

pub fn steps(note: &Note) -> Vec<Step> {
    let mut steps: Vec<Step> = note.section("Steps").unwrap_or_default().lines().filter_map(step_line).collect();
    let several = |texts: &mut dyn Iterator<Item = &str>| texts.collect::<std::collections::HashSet<_>>().len();
    // numbers that tell steps apart ("1. Phase", "2. Phase") stay
    if several(&mut steps.iter().map(|s| without_number(&s.text)))
        == several(&mut steps.iter().map(|s| s.text.as_str()))
    {
        for s in &mut steps {
            s.text = without_number(&s.text).to_string();
        }
    }
    steps
}

/// A section's list with its items made `items`: a line whose item did not
/// change stays byte for byte, and so does whatever a person wrote between
/// the items; new ones go after the last.
fn set_list<T: PartialEq>(
    note: &mut Note,
    name: &str,
    items: &[T],
    read: impl Fn(&str) -> Option<T>,
    write: impl Fn(&T) -> String,
) {
    let section = note.section(name).unwrap_or_default();
    let mut items = items.iter();
    let mut out: Vec<String> = Vec::new();
    let mut end = 0; // after the last item and the lines under it
    for line in section.lines() {
        match read(line) {
            Some(was) => {
                let Some(item) = items.next() else { continue };
                let indent = &line[..line.len() - line.trim_start().len()];
                out.push(if *item == was { line.to_string() } else { format!("{indent}{}", write(item)) });
                end = out.len();
            }
            None => {
                let under = end == out.len() && end > 0 && line.starts_with([' ', '\t']);
                out.push(line.to_string());
                if under {
                    end = out.len();
                }
            }
        }
    }
    if end == 0 {
        end = out.len();
    }
    out.splice(end..end, items.map(write));
    note.set_section(name, &out.join("\n"));
}

fn set_steps(note: &mut Note, steps: &[Step]) {
    set_list(note, "Steps", steps, step_line, |s| {
        let mark = if s.done {
            "x"
        } else if s.dropped {
            "-"
        } else if s.deferred {
            "~"
        } else {
            " "
        };
        format!("- [{mark}] {}", s.text)
    });
}

/// Defers the step with this number (`later`), or brings it back to the
/// work now: its text, or None when there is no such step not done.
pub fn defer_number(note: &mut Note, n: usize, later: bool) -> Option<String> {
    let mut steps = steps(note);
    let s = steps.get_mut(n.checked_sub(1)?).filter(|s| s.pending())?;
    s.deferred = later;
    let text = s.text.clone();
    set_steps(note, &steps);
    Some(text)
}

fn question_line(line: &str) -> Option<Question> {
    let l = line.trim_start();
    if let Some(t) = l.strip_prefix("- [ ] ") {
        return Some(Question { text: t.trim().to_string(), answer: None });
    }
    let t = l.strip_prefix("- [x] ").or_else(|| l.strip_prefix("- [X] "))?;
    let (q, a) = t.rsplit_once(ANSWERED).unwrap_or((t, ""));
    Some(Question { text: q.trim().to_string(), answer: Some(a.trim().to_string()) })
}

/// What stands between a question and its answer.
const ANSWERED: &str = " → ";

pub fn questions(note: &Note) -> Vec<Question> {
    note.section("Questions").unwrap_or_default().lines().filter_map(question_line).collect()
}

fn set_questions(note: &mut Note, qs: &[Question]) {
    set_list(note, "Questions", qs, question_line, |q| match &q.answer {
        None => format!("- [ ] {}", q.text),
        Some(a) => format!("- [x] {}{ANSWERED}{a}", q.text),
    });
}

/// Adds a question that waits on the user; false when it is already open.
pub fn add_question(note: &mut Note, text: &str) -> bool {
    let text = one_line(text);
    let mut qs = questions(note);
    if text.is_empty() || qs.iter().any(|q| q.answer.is_none() && q.text == text) {
        return false;
    }
    qs.push(Question { text, answer: None });
    set_questions(note, &qs);
    true
}

/// Answers the open question with this number (from 1, answered ones
/// counted) or the one open question whose text holds `which`: its text;
/// Err with how many open questions `which` fits when not exactly one.
pub fn answer(note: &mut Note, which: &str, answer: &str) -> Result<String, usize> {
    let mut qs = questions(note);
    let which = which.trim();
    let hits: Vec<usize> = match which.trim_end_matches('.').parse::<usize>() {
        Ok(n) => (n >= 1 && n <= qs.len() && qs[n - 1].answer.is_none()).then_some(n - 1).into_iter().collect(),
        Err(_) => {
            let part = which.to_lowercase();
            (0..qs.len())
                .filter(|&i| qs[i].answer.is_none() && !part.is_empty() && qs[i].text.to_lowercase().contains(&part))
                .collect()
        }
    };
    let [i] = hits[..] else { return Err(hits.len()) };
    // (an arrow in the answer would be read as the one before it)
    qs[i].answer = Some(one_line(answer).replace(ANSWERED, " -> "));
    let text = qs[i].text.clone();
    set_questions(note, &qs);
    Ok(text)
}

/// Adds an open step; false when the same step is already open.
pub fn add_step(note: &mut Note, text: &str) -> bool {
    let line = one_line(text);
    let mut steps = steps(note);
    let there = |t: &str| steps.iter().any(|s| s.pending() && s.text == t);
    // the next of a numbered list whose items read the same without it
    let next = line.trim_start().starts_with(&format!("{}", steps.len() + 1));
    let text = without_number(&line);
    let text = if there(text) && next { line.trim() } else { text };
    if text.is_empty() || steps.iter().any(|s| s.pending() && s.text == text) {
        return false;
    }
    steps.push(Step { done: false, deferred: false, dropped: false, text: text.to_string() });
    set_steps(note, &steps);
    true
}

/// Ticks off an open step; false when there is no such open step.
pub fn close_step(note: &mut Note, text: &str) -> bool {
    let mut steps = steps(note);
    let Some(s) = steps.iter_mut().find(|s| s.pending() && s.text == text.trim()) else {
        return false;
    };
    s.done = true;
    set_steps(note, &steps);
    true
}

/// Ticks off the step with this number (from 1, in the order of the note,
/// done and taken out steps counted): its text, or None when there is no
/// such open step.
pub fn close_number(note: &mut Note, n: usize) -> Option<String> {
    let mut steps = steps(note);
    let s = steps.get_mut(n.checked_sub(1)?).filter(|s| s.pending())?;
    s.done = true;
    let text = s.text.clone();
    set_steps(note, &steps);
    Some(text)
}

/// Ticks off the one open step whose text holds `part` (in any case): its
/// text; Err with how many open steps hold it when not exactly one does.
pub fn close_part(note: &mut Note, part: &str) -> Result<String, usize> {
    let part = part.trim().to_lowercase();
    let mut steps = steps(note);
    let hits: Vec<usize> = (0..steps.len())
        .filter(|&i| steps[i].pending() && !part.is_empty() && steps[i].text.to_lowercase().contains(&part))
        .collect();
    let [i] = hits[..] else { return Err(hits.len()) };
    steps[i].done = true;
    let text = steps[i].text.clone();
    set_steps(note, &steps);
    Ok(text)
}

/// Takes the step with this number (from 1, done steps counted) out of
/// the plan: its text, or None when there is no such step. Every other
/// step keeps its number.
pub fn drop_number(note: &mut Note, n: usize) -> Option<String> {
    let mut steps = steps(note);
    let s = steps.get_mut(n.checked_sub(1)?).filter(|s| !s.dropped)?;
    // a done step taken out is taken out (written as done, it would stay)
    s.dropped = true;
    s.done = false;
    s.deferred = false;
    let text = s.text.clone();
    set_steps(note, &steps);
    Some(text)
}

/// Opens a done step again (closed by mistake): its text, or None when the
/// step with this number is not a done one.
pub fn reopen_number(note: &mut Note, n: usize) -> Option<String> {
    let mut steps = steps(note);
    let s = steps.get_mut(n.checked_sub(1)?).filter(|s| s.done)?;
    s.done = false;
    let text = s.text.clone();
    set_steps(note, &steps);
    Some(text)
}

/// Rewrites the step with this number: its old text, or None when there
/// is no such step (or no text to give it).
pub fn edit_number(note: &mut Note, n: usize, text: &str) -> Option<String> {
    let line = one_line(text);
    let text = Some(without_number(&line)).filter(|t| !t.is_empty())?;
    let mut steps = steps(note);
    let s = steps.get_mut(n.checked_sub(1)?).filter(|s| !s.dropped)?;
    let old = std::mem::replace(&mut s.text, text.to_string());
    set_steps(note, &steps);
    Some(old)
}

/// What a person wrote above the first handoff, and the handoffs, newest
/// first.
fn read_handoffs(note: &Note) -> (String, Vec<Handoff>) {
    let section = note.section("Handoffs").unwrap_or_default();
    let mut above = String::new();
    let mut out: Vec<Handoff> = Vec::new();
    for (line, plain) in crate::note::marked(&section) {
        if let Some(h) = line.strip_prefix("### ").filter(|_| plain) {
            out.push(Handoff { heading: h.trim().to_string(), text: String::new() });
            continue;
        }
        let text = out.last_mut().map_or(&mut above, |h| &mut h.text);
        text.push_str(line);
        text.push('\n');
    }
    for h in &mut out {
        h.text = h.text.trim().to_string();
    }
    (above.trim().to_string(), out)
}

fn write_handoffs(note: &mut Note, above: &str, all: &[Handoff]) {
    let mut section: Vec<String> = all.iter().map(|h| format!("### {}\n{}", h.heading, h.text)).collect();
    if !above.is_empty() {
        section.insert(0, above.to_string());
    }
    note.set_section("Handoffs", &section.join("\n\n"));
}

/// Handoffs, newest first.
pub fn handoffs(note: &Note) -> Vec<Handoff> {
    read_handoffs(note).1
}

/// Select the same recent entries for a brief, but reuse the marked source
/// instead of joining and marking the entire Handoffs section a second time.
/// Mutating callers still read every entry and the original preface.
pub(crate) fn recent_handoffs(note: &Note, count: usize) -> Vec<Handoff> {
    let Some(lines) = note.marked_section("Handoffs") else { return Vec::new() };
    // Note::section joins its lines, trims both ends, then the full parser
    // reads them again. Mirror those boundary operations on borrowed lines.
    let Some(first) = lines.iter().position(|(l, _)| !l.trim().is_empty()) else { return Vec::new() };
    let last = lines.iter().rposition(|(l, _)| !l.trim().is_empty()).unwrap();
    let mut out: Vec<Handoff> = Vec::new();
    for (i, (raw, plain)) in lines.iter().enumerate().take(last + 1).skip(first) {
        let mut line = *raw;
        if i == first {
            line = line.trim_start();
        }
        if i == last {
            line = line.trim_end();
        } else {
            // A second lines() pass over joined lines strips one CR before
            // each inserted LF, including an imported doubled CR.
            line = line.strip_suffix('\r').unwrap_or(line);
        }
        if let Some(h) = line.strip_prefix("### ").filter(|_| *plain) {
            if out.len() == count {
                break;
            }
            out.push(Handoff { heading: h.trim().to_string(), text: String::new() });
        } else if let Some(h) = out.last_mut() {
            if h.text.is_empty() {
                // A long single-line handoff need not grow again just for
                // the trailing newline.
                h.text.reserve(line.len().saturating_add(1));
            }
            h.text.push_str(line);
            h.text.push('\n');
        }
    }
    for h in &mut out {
        let start = h.text.len() - h.text.trim_start().len();
        if start > 0 {
            h.text.drain(..start);
        }
        h.text.truncate(h.text.trim_end().len());
    }
    out
}

/// Takes out the handoff with this heading (pg undo of one pg wrote).
pub fn remove_handoff(note: &mut Note, heading: &str) {
    let (above, mut all) = read_handoffs(note);
    let before = all.len();
    all.retain(|h| h.heading != heading);
    if all.len() < before {
        write_handoffs(note, &above, &all);
    }
}

/// Adds a handoff on top (the newest is read first), in place of the one
/// headed `replaces` (the same conversation finishing again). Headings in
/// its text go below its own.
/// Notes and rules not to be given unasked (`pg write --mute`): kept in the
/// project note, so every computer knows.
const MUTED: &str = "muted";

pub fn muted(note: &Note) -> Vec<String> {
    note.props.list(MUTED)
}

/// Mutes a note, or lets it speak again; whether that changed anything.
pub fn mute(note: &mut Note, id: &str, on: bool) -> bool {
    let mut all = muted(note);
    let had = all.iter().any(|m| m == id);
    if had == on {
        return false;
    }
    all.retain(|m| m != id);
    if on {
        all.push(id.to_string());
    }
    if all.is_empty() {
        note.props.remove(MUTED);
    } else {
        note.props.set(MUTED, crate::note::Value::List(all));
    }
    true
}

pub fn add_handoff(note: &mut Note, heading: &str, text: &str, replaces: Option<&str>) {
    let (above, mut all) = read_handoffs(note);
    all.retain(|h| Some(h.heading.as_str()) != replaces);
    all.insert(0, Handoff { heading: heading.to_string(), text: crate::note::below(text.trim(), 3) });
    write_handoffs(note, &above, &all);
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/project/plan.rs"]
mod tests;
