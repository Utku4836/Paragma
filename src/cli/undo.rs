//! pg undo: a change to memory taken back. Every command that changes it
//! keeps what was there first (safe/trash.rs), so its files, folder links
//! and skill copies come back together; taking one back is a change too.
//! What pg did by itself (a handoff it wrote, a draft record) is taken
//! back as its own step, as the event log says it was done.
//!
//! ```text
//! pg undo            takes back the last change
//! pg undo --list     the changes, newest first, with numbers
//! pg undo 812        takes that one back
//! ```

use super::{Context, NOT_FOUND, USAGE, fail};
use crate::index::{Index, update_note};
use crate::output::{ago, now};
use crate::project::{Home, Project, files, plan};
use crate::safe::trash::{self, By, Entry as Change};
use crate::state::State;
use crate::state::journal::{Did, Entry};
use anyhow::Result;
use std::collections::HashMap;

#[derive(clap::Args)]
pub struct Args {
    /// The number of the change to take back (pg undo --list), or last; none: the last one
    which: Option<String>,

    /// List the changes, newest first
    #[arg(long, conflicts_with = "which")]
    list: bool,

    /// pg's own action at this event of the project's log (the screen)
    #[arg(long, hide = true, conflicts_with_all = ["which", "list"])]
    event: Option<i64>,
}

impl Args {
    pub fn changes(&self) -> bool {
        !self.list
    }
}

/// How far back pg undo looks into the event log.
const DAYS: i64 = 30;

/// Changes pg undo --list shows.
const LISTED: usize = 30;

/// Lines of each side shown when a file changed since.
const SHOWN: usize = 8;

/// pg's own actions it can take back one by one.
const OWN: &[&str] = &["handoff", "draft", "flaky", "rule-draft", "outcome", "recipe"];

/// What pg undo can take back: a change kept in the trash, or an action pg
/// did by itself before changes were kept.
enum Pick<'a> {
    Change(&'a Change),
    Action(&'a Entry),
}

struct Seen<'a> {
    home: &'a Home,
    project: Option<&'a Project>,
    /// Oldest first.
    changes: Vec<Change>,
    /// Taken back change -> the change that did it.
    gone: HashMap<u64, u64>,
    /// The project's actions not taken back that no change holds.
    actions: Vec<Entry>,
    /// All its actions, to say a change of pg's in words.
    log: Vec<Entry>,
}

impl<'a> Seen<'a> {
    fn new(cx: &'a Context) -> Result<Seen<'a>> {
        let home = &cx.home;
        trash::adopt(home)?;
        let changes = trash::entries(home);
        let gone = trash::taken_back(&changes);
        let project = cx.project.as_ref();
        let (mut actions, mut log) = (Vec::new(), Vec::new());
        if let Some(p) = project {
            let state = State::open(p)?;
            let kept =
                |seq: i64| changes.iter().any(|c| c.header.event.as_ref().is_some_and(|e| e.0 == p.name && e.1 == seq));
            actions = undoable(&state)?.into_iter().filter(|e| !kept(e.seq)).collect();
            log = state.journal(now() - DAYS * 86_400)?;
        }
        Ok(Seen { home, project, changes, gone, actions, log })
    }

    fn change(&self, n: u64) -> Option<&Change> {
        self.changes.iter().find(|c| c.header.n == n)
    }

    /// Whether a change is this project's business: it changed it, came
    /// from it, or changed no project (personal memory), or took one out.
    fn here(&self, c: &Change) -> bool {
        let h = &c.header;
        self.project.is_none_or(|p| {
            h.projects.is_empty()
                || h.projects.contains(&p.name)
                || h.from.as_ref() == Some(&p.name)
                || !h.removed.is_empty()
        })
    }

    /// The last change a person or an agent would mean: not a sync's or
    /// pg's upkeep, not an undo, not taken back.
    fn last(&self) -> Option<Pick<'_>> {
        let change = self.changes.iter().rev().find(|c| {
            matches!(c.header.by, By::User | By::Auto)
                && c.header.undoes.is_none()
                && !self.gone.contains_key(&c.header.n)
                && self.here(c)
                && trash::can_undo(c)
        });
        let action = self.actions.iter().rev().find(|e| takeable(e));
        match (change, action) {
            (Some(c), Some(a)) if a.at > c.header.at => Some(Pick::Action(a)),
            (Some(c), _) => Some(Pick::Change(c)),
            (None, a) => a.map(Pick::Action),
        }
    }

    fn numbered(&self, which: &str) -> Result<Pick<'_>> {
        let n: u64 = which
            .trim_start_matches('#')
            .parse()
            .map_err(|_| fail(USAGE, "give its number (pg undo --list) or last"))?;
        if let Some(by) = self.gone.get(&n) {
            return Err(fail(NOT_FOUND, format!("{n} was taken back already: pg undo {by} brings it back")));
        }
        if let Some(c) = self.change(n) {
            return Ok(Pick::Change(c));
        }
        self.actions
            .iter()
            .find(|e| u64::try_from(e.seq) == Ok(n))
            .map(Pick::Action)
            .ok_or_else(|| fail(NOT_FOUND, format!("nothing to undo is numbered {n} (pg undo --list)")))
    }

    /// The event of pg's own action a change holds, when the log still has it.
    fn action_of(&self, c: &Change) -> Option<&Entry> {
        let (project, seq) = c.header.event.as_ref()?;
        let here = self.project.is_some_and(|p| p.name == *project);
        self.log.iter().find(|e| here && e.seq == *seq && matches!(e.did, Did::Auto { .. }))
    }

    /// One line on a change.
    fn said(&self, c: &Change) -> String {
        let h = &c.header;
        let what = match self.action_of(c) {
            Some(e) => describe(e),
            None => h.summary.clone(),
        };
        let what = match (h.undoes, h.by) {
            (Some(of), _) => match self.change(of) {
                Some(taken) => format!("took back {of}: {}", taken.header.summary),
                None => format!("took back: {what}"),
            },
            (None, By::Auto) => format!("pg by itself: {what}"),
            (None, By::Sync) => format!("sync: {what}"),
            (None, By::Pg) if h.command != trash::ADOPTED => format!("pg: {what}"),
            (None, By::Pg) => what,
            (None, By::User) => what,
        };
        match trash::can_undo(c) {
            true => what,
            false => format!("{what} (a key's old value is not kept)"),
        }
    }

    /// What can be taken back, the newest first: number, what it was.
    fn rows(&self) -> Vec<(u64, String)> {
        let mut rows: Vec<(i64, u64, String)> = self
            .changes
            .iter()
            .filter(|c| !self.gone.contains_key(&c.header.n))
            .map(|c| {
                let when = match c.header.command == trash::ADOPTED {
                    true => "archived earlier".to_string(),
                    false => ago(c.header.at, now()),
                };
                (c.header.at, c.header.n, format!("{} ({when})", self.said(c)))
            })
            .chain(self.actions.iter().map(|e| {
                (
                    e.at,
                    u64::try_from(e.seq).unwrap_or_default(),
                    format!("pg by itself: {} ({})", describe(e), ago(e.at, now())),
                )
            }))
            .collect();
        rows.sort_by_key(|(at, n, _)| std::cmp::Reverse((*at, *n)));
        rows.into_iter().map(|(_, n, line)| (n, line)).collect()
    }

    fn list(&self) {
        let rows = self.rows();
        if rows.is_empty() {
            println!("nothing to undo");
            return;
        }
        println!("changes to memory ({}), newest first:", rows.len());
        for (n, line) in rows.iter().take(LISTED) {
            println!("{n}. {line}");
        }
        if rows.len() > LISTED {
            println!("({} older ones: pg trash)", rows.len() - LISTED);
        }
        println!("take one back: pg undo <number>");
    }
}

/// The changes of a project's business that can be taken back, for the screen.
pub fn changes_of(home: &Home, project: &Project) -> Result<Vec<(u64, String)>> {
    let cx = Context {
        home: Home { root: home.root.clone() },
        project: Some(project.clone()),
        budget: 0,
        cwd: std::env::current_dir()?,
    };
    Ok(Seen::new(&cx)?.rows())
}

fn takeable(e: &Entry) -> bool {
    matches!(&e.did, Did::Auto { what, .. } if OWN.contains(&what.as_str()))
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    let seen = Seen::new(cx)?;
    if a.list {
        seen.list();
        return Ok(());
    }
    let pick = if let Some(seq) = a.event {
        let project = cx.need_project()?;
        match seen.changes.iter().find(|c| c.header.event.as_ref().is_some_and(|e| e.0 == project.name && e.1 == seq)) {
            Some(c) => seen.numbered(&c.header.n.to_string())?,
            None => seen
                .actions
                .iter()
                .find(|e| e.seq == seq)
                .map(Pick::Action)
                .ok_or_else(|| fail(NOT_FOUND, "that was taken back already (pg undo --list)"))?,
        }
    } else {
        match a.which.as_deref() {
            None => match seen.last() {
                Some(p) => p,
                None => {
                    println!("nothing to undo");
                    return Ok(());
                }
            },
            Some(w) if w.eq_ignore_ascii_case("last") => {
                seen.last().ok_or_else(|| fail(NOT_FOUND, "nothing to undo"))?
            }
            Some(w) => seen.numbered(w)?,
        }
    };
    match pick {
        Pick::Action(e) => take_action(cx, e),
        Pick::Change(c) => take_change(cx, &seen, c),
    }
}

/// An action of pg's own taken back the way it was done: what changed since
/// stays.
fn take_action(cx: &Context, e: &Entry) -> Result<()> {
    let project = cx.need_project()?;
    let state = State::open(project)?;
    let undo = trash::change(By::User, "undo");
    let said = take_back(project, &state, e)?;
    state.record(Did::Undone { of: e.seq })?;
    // (no change of that number to hold back: 0 says it took an action back)
    let by = undo.undoes(&cx.home, 0)?;
    super::copy_skills(cx, project);
    println!("ok undone {}: {said} (pg undo {by} brings it back)", e.seq);
    Ok(())
}

fn take_change(cx: &Context, seen: &Seen, c: &Change) -> Result<()> {
    let n = c.header.n;
    let removes: Vec<String> = trash::made_by(c).into_iter().filter(|p| cx.home.project(p).is_some()).collect();
    if !removes.is_empty() {
        super::owner_only(&format!(
            "pg undo {n} takes project {} out of Paragma's memory (never a code folder; an earlier change: pg undo <number>)",
            removes.join(", ")
        ))?;
    }
    // pg's own action, when its log still knows it: taken back its way
    if let Some(e) = seen.action_of(c).filter(|e| takeable(e) && c.header.undoes.is_none()) {
        let project = cx.need_project()?;
        let state = State::open(project)?;
        let undo = trash::change(By::User, "undo");
        let said = take_back(project, &state, e)?;
        state.record(Did::Undone { of: e.seq })?;
        let by = undo.undoes(&cx.home, n)?;
        super::copy_skills(cx, project);
        println!("ok undone {n}: {said} (pg undo {by} brings it back)");
        return Ok(());
    }
    let conflicts = trash::conflicts(seen.home, c);
    if !conflicts.is_empty() {
        for x in conflicts.iter().take(3) {
            println!("{}", conflict_said(x));
        }
        if conflicts.len() > 3 {
            println!("({} more changed since)", conflicts.len() - 3);
        }
        return Err(fail(
            USAGE,
            format!(
                "{n} is not taken back: what it changed changed again since. Take the newer changes back first (pg undo --list)"
            ),
        ));
    }
    // copies of skills in code folders: taken out while memory moves
    let folders = |name: &str| seen.home.project(name).map(|p| (cx.code_dirs(&p), p));
    for (dirs, p) in c.header.projects.iter().filter_map(|name| folders(name)) {
        crate::project::publish::withdraw(&p, &dirs);
    }
    let applied = {
        let moving = trash::moves_whole(c);
        let _locks = c
            .header
            .projects
            .iter()
            .filter(|name| !moving.contains(*name))
            .filter_map(|name| seen.home.project(name))
            .map(|p| files::WriteLock::take(&p.meta_dir()))
            .collect::<Result<Vec<_>>>()?;
        trash::apply(seen.home, c)
    };
    // (the copies come back even when it stopped half way)
    for name in &c.header.projects {
        if let Some(p) = seen.home.project(name) {
            super::copy_skills(cx, &p);
            Index::open(&p)?;
        }
    }
    let by = applied?;
    if let Some(e) = seen.action_of(c)
        && let Some(p) = seen.project
    {
        State::open(p)?.record(Did::Undone { of: e.seq })?;
    }
    let by = by.map(|m| format!(" (pg undo {m} brings it back)")).unwrap_or_default();
    match c.header.undoes.filter(|of| *of > 0).and_then(|of| seen.change(of)) {
        Some(of) => println!("ok took back {n}: {} again (change {}){by}", of.header.summary, of.header.n),
        None => println!("ok took back {n}: {}{by}", seen.said(c)),
    }
    Ok(())
}

/// Both sides of a file that changed since.
fn conflict_said(x: &trash::Conflict) -> String {
    let side = |bytes: &Option<Vec<u8>>| match bytes.as_deref().map(std::str::from_utf8) {
        None => "  (not there)".to_string(),
        Some(Err(_)) => "  (not text)".to_string(),
        Some(Ok(text)) => {
            let (text, _) = crate::record::secrets::mask(text);
            let mut lines: Vec<String> = text.lines().take(SHOWN).map(|l| format!("  | {l}")).collect();
            if text.lines().count() > SHOWN {
                lines.push(format!("  | ... ({} lines)", text.lines().count()));
            }
            lines.join("\n")
        }
    };
    if x.key_file {
        return format!("{} changed since (a key file: its text is not shown)", x.path);
    }
    let kept = x.kept.as_ref().filter(|k| k.is_file()).map(|k| format!(" ({})", k.display())).unwrap_or_default();
    format!(
        "{} changed since.\n as it would be put back{kept}:\n{}\n as it is now:\n{}",
        x.path,
        side(&x.was),
        side(&x.now)
    )
}

/// A project that was removed is not made again by its name alone.
pub(crate) fn refuse_removed(home: &Home, name: &str) -> Result<()> {
    match removed(home, name)? {
        Some(said) => Err(fail(USAGE, said)),
        None => Ok(()),
    }
}

/// What to say of a removed project's name; None: none was removed.
pub(crate) fn removed(home: &Home, name: &str) -> Result<Option<String>> {
    Ok(trash::removal(home, name)?.map(|(n, at)| {
        let when = at.map(|at| format!(" {}", ago(at, now()))).unwrap_or_default();
        format!("{name} was removed{when}: pg undo {n} brings it back (a new one: pg open {name} --new)")
    }))
}

/// pg's own actions of the last days that were not taken back, oldest first.
pub fn undoable(state: &State) -> Result<Vec<Entry>> {
    let all = state.journal(now() - DAYS * 86_400)?;
    let undone: Vec<i64> =
        all.iter().filter_map(|e| if let Did::Undone { of } = e.did { Some(of) } else { None }).collect();
    Ok(all.into_iter().filter(|e| matches!(e.did, Did::Auto { .. }) && !undone.contains(&e.seq)).collect())
}

/// One line on what pg did.
pub fn describe(e: &Entry) -> String {
    let Did::Auto { what, target, detail } = &e.did else { return String::new() };
    match what.as_str() {
        "handoff" => format!("wrote a handoff for a conversation that stopped without one ({detail})"),
        "draft" => format!("wrote {target}, a draft record of an error a test run fixed"),
        "flaky" => format!("wrote {target}, a draft record of a flaky test"),
        "rule-draft" => format!("wrote {target}, a draft rule from {detail}, a fix that kept coming back"),
        "outcome" => format!("noted on {target} that its fix did not help"),
        "recipe" => "kept the commands that pass here in the project note".to_string(),
        "model" => format!("{target} (autonomous mode)"),
        other => format!("{other} {target}"),
    }
}

/// Takes one action back; what it did.
fn take_back(project: &Project, state: &State, e: &Entry) -> Result<String> {
    let Did::Auto { what, target, detail } = &e.did else { return Ok(String::new()) };
    match what.as_str() {
        "handoff" => {
            let (_, found) = update_note(project, plan::FILE, |n, _, _| {
                let before = plan::handoffs(n).len();
                plan::remove_handoff(n, detail);
                Ok(plan::handoffs(n).len() < before)
            })?;
            // that conversation may write its own again
            if state.get(&format!("handoff:{target}")).as_deref() == Some(detail.as_str()) {
                state.set(&format!("handoff:{target}"), "")?;
            }
            Ok(if found { format!("the handoff {detail} is out") } else { "that handoff was already gone".into() })
        }
        "draft" | "flaky" => {
            let path = project.dir.join(detail);
            let still_draft = crate::project::files::read_text(&path)
                .map(|t| crate::note::Note::parse(&t).props.text("status") == Some("draft"))
                .unwrap_or(false);
            if !still_draft {
                return Err(fail(
                    USAGE,
                    format!("{target} is no longer a draft (confirmed or changed): pg rm {target} takes it out"),
                ));
            }
            super::rm::take_out(project, detail, false)?;
            Ok(format!("{target} moved to .archive (pg mv brings it back)"))
        }
        "rule-draft" => {
            let (_, out) = update_note(project, crate::record::RULES_FILE, |n, _, _| {
                let mut found = None;
                let lines: Vec<String> = n
                    .body
                    .lines()
                    .filter(|l| match crate::note::rule_line(l) {
                        Some((id, text)) if id == target => {
                            found = Some(text.starts_with("(draft)"));
                            !text.starts_with("(draft)")
                        }
                        _ => true,
                    })
                    .map(str::to_string)
                    .collect();
                if found == Some(true) {
                    n.body = lines.join("\n");
                }
                Ok(found)
            })?;
            match out {
                Some(true) => Ok(format!("the draft rule {target} is out")),
                Some(false) => Err(fail(USAGE, format!("{target} was confirmed: pg rm {target} takes it out"))),
                None => Ok(format!("{target} was already gone")),
            }
        }
        "outcome" => {
            let (path, line) = detail.split_once('\t').unwrap_or((detail.as_str(), ""));
            let (_, found) = update_note(project, path, |n, _, _| {
                let Some(section) = n.section("Outcomes") else { return Ok(false) };
                let kept: Vec<&str> = section.lines().filter(|l| l.trim() != line.trim()).collect();
                if kept.len() == section.lines().count() {
                    return Ok(false);
                }
                // the last line out: no empty heading left behind
                if kept.iter().all(|l| l.trim().is_empty()) {
                    n.remove_section("Outcomes");
                } else {
                    n.set_section("Outcomes", &kept.join("\n"));
                }
                Ok(true)
            })?;
            Ok(if found { format!("the line on {target} is out") } else { "that line was already gone".into() })
        }
        "recipe" => {
            use crate::kernel::errors::RECIPE_SECTION;
            let before = detail.replace('\u{1f}', "\n");
            let mine = state.get("recipe:written").unwrap_or_default();
            let (_, done) = update_note(project, plan::FILE, |n, _, _| {
                // changed since by someone: theirs stays
                if n.section(RECIPE_SECTION).is_some_and(|s| s.trim() != mine.trim()) {
                    return Ok(false);
                }
                if before.trim().is_empty() {
                    n.remove_section(RECIPE_SECTION);
                } else {
                    n.set_section(RECIPE_SECTION, &before);
                }
                Ok(true)
            })?;
            if !done {
                return Err(fail(
                    USAGE,
                    "the commands in the project note were changed since: edit them there (pg write)",
                ));
            }
            state.set("recipe:written", &before)?;
            // taken back once: not written again by itself
            state.set("recipe:off", "1")?;
            Ok("the project note's commands are as they were".into())
        }
        "model" => Err(fail(
            USAGE,
            format!(
                "the autonomous mode did this and is out of pg since 1.1: put it right by hand ({target}). \
                 What it archived is in the project's .archive folder (pg mv brings a note back)"
            ),
        )),
        other => Err(fail(USAGE, format!("this pg does not know how to take back {other:?}"))),
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/undo.rs"]
mod tests;
