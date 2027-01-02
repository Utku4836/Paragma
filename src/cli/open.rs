//! pg open: start or continue the work on a project, and get its brief.
//!
//! ```text
//! pg open shop --goal "Refunds through the new provider" --step "Add the client"
//! pg open                 the project linked to this folder
//! ```
//!
//! The folder it runs in is linked to the project, so later commands here
//! (and a new conversation's `pg open`) know the project without its name.
//! The brief gathers what an agent would otherwise look up in five to ten
//! calls: the goal, the open steps, the last handoff, what other
//! conversations are doing, and the rules, decisions and errors that match
//! the goal and the steps.

mod focus;

use super::{Context, USAGE, fail};
use crate::code::{CodeIndex, git, work};
use crate::index::{Index, update_note};
use crate::note::{Kind, Note};
use crate::output::{Budget, ago, count, now, one_line};
use crate::project::names::{self, Match};
use crate::project::{Project, files, plan};
use crate::search;
use crate::state::State;
use crate::state::conversation;
use crate::state::journal::Did;
use crate::state::links::Links;
use crate::testrun;
use anyhow::Result;
use std::path::Path;

#[derive(clap::Args)]
pub struct Args {
    /// The project (default: the one linked to this folder)
    name: Vec<String>,

    /// What the work is for (replaces the goal)
    #[arg(long, allow_hyphen_values = true)]
    goal: Option<String>,

    /// A step of the work (repeat for more)
    #[arg(long = "step", value_name = "STEP", allow_hyphen_values = true)]
    steps: Vec<String>,

    /// A decision the user made for the work (repeat for more): kept as a decision record
    #[arg(long = "decision", value_name = "DECISION", allow_hyphen_values = true)]
    decisions: Vec<String>,

    /// Start a new project even when the name is close to an existing one
    #[arg(long)]
    new: bool,
}

/// How the name given led to the project.
enum How {
    New { similar: Vec<String> },
    Continued,
    SameName(String),
    Close(String),
    OfThisFolder,
}

/// Open steps listed in full.
/// Steps whose subject the brief looks up in memory.
const STEPS_ASKED: usize = 3;
const BEHIND_SHOWN: usize = 3;
const STEPS_SHOWN: usize = 10;
/// Characters of a step shown in the brief.
const STEP_CHARS: usize = 110;
/// Open questions listed in full.
const QUESTIONS_SHOWN: usize = 8;
/// Handoffs before the last one, listed as one line each.
const EARLIER_HANDOFFS: usize = 2;
/// Files listed as likely to be touched, or as changed.
const LIKELY: usize = 5;
/// What being the most central code to the work adds to a file's score:
/// none for now. Measured on this repository's history (a commit's subject
/// as the goal, its files as the answer, bench/local/likely_code.py):
/// 0.05 changed nothing, 0.1 to 0.4 named the right file first less often
/// (40 of 64, then 39, 35, 29). PG_RANK=<weight> tries it on other code.
const CENTRAL: f32 = 0.0;
/// Skills named in the brief.
const SKILLS_SHOWN: usize = 12;
/// Tokens of the brief for the kernel's hints.
const HINT_TOKENS: usize = 250;
/// Commits read for "usually changes with".
const TOGETHER_COMMITS: usize = 300;
/// How close in meaning (plus name) code must be to the goal to be listed.
const LIKELY_MIN: f32 = 0.35;
/// Rules listed as matching the goal and steps (before the others).
const RELEVANT_RULES: usize = 6;
/// Matches below this share of the best one are left out of the brief.
const RELEVANT_RATIO: f64 = 0.5;
/// Decisions and errors listed as matching the goal and the steps.
const RELEVANT: usize = 8;

impl Args {
    pub(super) fn only_looks(&self) -> bool {
        self.goal.is_none() && self.steps.is_empty() && self.decisions.is_empty() && !self.new
    }
}

pub fn run(cx: &Context, mut a: Args) -> Result<()> {
    let warning = super::mask_all(a.goal.iter_mut().chain(a.steps.iter_mut()).chain(a.decisions.iter_mut()));
    let names: Vec<String> = cx.home.projects().into_iter().map(|p| p.name).collect();
    let links = Links::load(&cx.home);
    let linked: Vec<String> = links.projects_of(&cx.cwd).into_iter().filter(|p| names.contains(p)).collect();
    // what an agent may call the project of this folder: the folder's name
    let mut folders = links.folder_names(&cx.cwd);
    folders.extend(cx.cwd.file_name().map(|f| f.to_string_lossy().into_owned()));
    let folders: Vec<String> = folders.iter().map(|f| names::slug(f)).collect();
    let given = a.name.join(" ").trim().to_string();
    let (name, how) = choose(cx, &given, &names, &linked, &folders, a.new)?;
    let project = match cx.home.project(&name) {
        Some(p) => p,
        None => cx.home.create_project(&name).map_err(|e| {
            // a name it cannot take is the caller's to fix; a folder pg may not write is not
            if crate::db::denied(&e) { e } else { fail(USAGE, e.to_string()) }
        })?,
    };

    let state = State::open(&project)?;
    let has_note = project.note_file(plan::FILE).exists();
    if !has_note || a.goal.is_some() || !a.steps.is_empty() {
        let (_, added) = update_note(&project, plan::FILE, |n, exists, _| {
            if !exists {
                n.props.set_text("type", Kind::Project.as_str());
                n.props.set_text("title", project.name.clone());
            }
            if let Some(g) = &a.goal {
                plan::set_goal(n, g);
            }
            Ok(a.steps.iter().filter(|s| plan::add_step(n, s)).cloned().collect::<Vec<_>>())
        })?;
        for s in added {
            state.record(Did::Step { text: s.clone() })?;
        }
    }
    if linkable(cx) && !crate::db::copied() {
        Links::link(&cx.home, &cx.cwd, &project.name)?;
    }
    state.touch_session(&work_folder(cx, &project.name))?;
    state.record(Did::Open)?;
    if conversation::agent_session() {
        let _ = crate::state::opened::note(&cx.home, conversation::key(), &project.name);
    }
    let mut recorded = Vec::new();
    for d in &a.decisions {
        let input = crate::record::DecisionInput {
            text: d,
            title: None,
            why: None,
            alternatives: None,
            supersedes: None,
            commit: crate::code::head_commit(&cx.home, &project),
        };
        let w = crate::record::decision(&project, &input)?;
        state.record(Did::Write { kind: "decision".into(), id: w.id.clone(), what: w.what.clone() })?;
        recorded.push(w.id);
    }

    let others: Vec<String> = linked.into_iter().filter(|p| *p != project.name).collect();
    super::take_in_skills(cx, &project);
    print!("{}", brief(cx, &project, &state, &first_line(&project.name, &how), &how, &others, false)?);
    if !recorded.is_empty() {
        println!("decisions recorded: {}", recorded.join(", "));
    }
    if let Some(w) = warning {
        println!("{w}");
    }
    Ok(())
}

/// The brief of the project linked to this folder, for a conversation that
/// starts (a hook): what `pg open` with no name prints, and the
/// conversation counts as having opened the project. `compacted`: it is
/// the same conversation, whose context was made short.
pub fn brief_at_start(cx: &Context, project: &Project, compacted: bool) -> Result<String> {
    let state = State::open(project)?;
    state.touch_session(&work_folder(cx, &project.name))?;
    state.record(Did::Open)?;
    // other projects of this very folder: named, the one used last is this
    let others: Vec<String> = Links::load(&cx.home)
        .projects_of(&cx.cwd)
        .into_iter()
        .filter(|p| *p != project.name && cx.home.project(p).is_some())
        .collect();
    brief(cx, project, &state, &first_line(&project.name, &How::Continued), &How::Continued, &others, compacted)
}

/// The project a name means (see project/names.rs).
fn choose(
    cx: &Context,
    given: &str,
    names: &[String],
    linked: &[String],
    folders: &[String],
    new: bool,
) -> Result<(String, How)> {
    if given.is_empty() {
        return match &cx.project {
            Some(p) => Ok((p.name.clone(), How::Continued)),
            None if names.is_empty() => Err(fail(USAGE, "no projects yet: pg open <name> starts one")),
            None => Err(fail(
                USAGE,
                format!(
                    "no project is linked to this folder: pg open <name> starts or continues one (projects: {})",
                    names.join(", ")
                ),
            )),
        };
    }
    let slug = names::slug(given);
    if slug.is_empty() {
        return Err(fail(USAGE, format!("{given:?} cannot be a project name: use letters and digits")));
    }
    if new {
        if names.contains(&slug) {
            return Err(fail(USAGE, format!("project {slug} exists: pg open {slug} continues it")));
        }
        return Ok((slug, How::New { similar: Vec::new() }));
    }
    let found = names::match_name(given, names);
    let of_this_folder = (names::GENERIC.contains(&slug.as_str()) || folders.contains(&slug)) && !linked.is_empty();
    if !matches!(found, Match::Same(_)) && !of_this_folder {
        // a removed project is not silently started again
        super::undo::refuse_removed(&cx.home, &slug)?;
    }
    match found {
        Match::Same(e) if e == given => Ok((e, How::Continued)),
        Match::Same(e) => Ok((e, How::SameName(given.to_string()))),
        _ if of_this_folder => Ok((linked[0].clone(), How::OfThisFolder)),
        Match::Close(e) => Ok((e, How::Close(given.to_string()))),
        // a new name in a folder that already has its project: most likely
        // a name made up for the task, which would start an empty project
        // and hide the project's memory; a new one only when asked
        Match::Similar(_) | Match::None if !linked.is_empty() => Err(fail(
            USAGE,
            format!(
                "this folder belongs to project {}: pg open {} continues it (the same --goal, --step and --decision work there); a separate project {slug}: pg open {slug} --new",
                linked.join(", "),
                linked[0]
            ),
        )),
        Match::Similar(similar) => Ok((slug, How::New { similar })),
        Match::None => Ok((slug, How::New { similar: Vec::new() })),
    }
}

fn first_line(name: &str, how: &How) -> String {
    match how {
        How::New { .. } => format!("ok {name} (new project)"),
        How::Continued => format!("ok {name} (continued)"),
        How::SameName(g) => format!("ok {name} (continued: same name as {g:?})"),
        How::Close(g) => format!("ok {name} (continued: close to {g:?}; a new project instead: pg open {g:?} --new)"),
        How::OfThisFolder => format!("ok {name} (continued: the project of this folder)"),
    }
}

/// Whether to link the folder pg runs in: not the home folder, a drive's
/// root or Paragma's own folder, which would link everything below them.
fn linkable(cx: &Context) -> bool {
    let home = std::env::home_dir();
    // A bundled stdio server may be started in the plugin root. Never
    // attach that installation directory as a project's source checkout.
    if crate::upgrade::bundle_root().is_some_and(|root| {
        cx.cwd.canonicalize().is_ok_and(|cwd| root.canonicalize().is_ok_and(|r| cwd.starts_with(r)))
    }) {
        return false;
    }
    cx.cwd.parent().is_some() && home.as_deref() != Some(cx.cwd.as_path()) && !cx.cwd.starts_with(&cx.home.root)
}

fn brief(
    cx: &Context,
    project: &Project,
    state: &State,
    first: &str,
    how: &How,
    others: &[String],
    compacted: bool,
) -> Result<String> {
    crate::output::mark("brief: start");
    // git takes a while to start (about 0.1 s on Windows): what the brief
    // will ask it runs from now on, side by side, while the rest is read
    let folders = cx.code_dirs(project);
    crate::code::files::list_ahead(&folders);
    crate::code::git::changed_ahead(&folders, &cx.home);
    let last_finish = state.last_finish();
    for f in &folders {
        crate::code::git::together_ahead(Path::new(f), TOGETHER_COMMITS);
        crate::code::git::releases_ahead(Path::new(f));
        if let Some(at) = last_finish {
            crate::code::git::since_ahead(Path::new(f), at + 1);
        }
    }
    // the owner's card comes on top of the project's own room
    let card = super::personal::card(&cx.home, state);
    let room: usize = card.iter().map(|l| crate::output::tokens(l)).sum();
    let mut b = Budget::new(cx.budget + room);
    b.add(first);
    for line in &card {
        b.add(line);
    }
    // a newer pg on npm
    if let Some(line) = crate::upgrade::latest::newer_line(&cx.home) {
        b.add(&line);
    }
    crate::upgrade::latest::check_latest_later(&cx.home);
    for line in crate::damage::lines(&cx.home, Some(project)) {
        b.add(&line);
    }
    // a sync that stopped, or did not spread something (said once)
    for line in crate::sync::guard::brief_lines(&cx.home) {
        b.add(&line);
    }
    // corrections made in the copies of its skills
    for line in crate::project::publish::said(project, state, &folders) {
        b.add(&line);
    }
    if let How::New { similar } = how {
        for s in similar.iter().take(3) {
            let open = open_steps(cx.home.project(s).as_ref());
            b.add(&format!("similar project: {s} ({}); if it is the same work: pg open {s}", count(open, "open step")));
        }
    }
    if matches!(how, How::New { .. }) {
        // the first conversation: how the user wants to work, kept as rules
        b.add(
            "a new project: before the work, ask the user two things and keep the answers as rules (pg write --rule \"...\"): should you push back on their ideas or do as asked; what the project is for and who uses it",
        );
    }
    if !others.is_empty() {
        b.add(&format!("this folder is also linked to: {}", others.join(", ")));
    }

    // what the kernel decides from: the event log, the runs, what was said
    let facts = super::perceive::facts(project, state, compacted)?;
    // before the handoffs are read: one that a conversation did not write
    let mut advice = if crate::settings::Settings::load(&cx.home).mode == "manual" {
        Vec::new()
    } else {
        super::act::handoffs_for_stopped(project, state, &facts, &cx.code_dirs(project))?
    };
    let facts = if advice.is_empty() { facts } else { crate::kernel::Facts { said: state.said()?, ..facts } };
    advice.extend(super::act::repeated_errors(project, state, &facts)?);
    let claims = crate::kernel::conversations::claims(&facts);
    let note = files::read_text(&project.note_file(plan::FILE)).map(|t| Note::parse(&t)).unwrap_or_default();
    let goal = plan::goal(&note);
    let steps = plan::steps(&note);
    let open: Vec<&plan::Step> = steps.iter().filter(|s| s.open()).collect();
    let index = Index::open(project)?;
    let questions: Vec<(usize, plan::Question)> =
        plan::questions(&note).into_iter().enumerate().filter(|(_, q)| q.answer.is_none()).collect();
    let first_open = matches!(how, How::New { .. });
    focus::write(
        &mut b,
        focus::Input {
            project,
            state,
            facts: &facts,
            claims: &claims,
            steps: &steps,
            questions: &questions,
            index: &index,
            first_open,
            compacted,
        },
    );
    let heard: Vec<String> = crate::project::bridges::heard(&cx.home, project).into_iter().map(|p| p.name).collect();
    if !heard.is_empty() {
        b.add(&format!("hears also: {} (their notes come as <project>:<id>)", heard.join(", ")));
    }
    if goal.is_empty() {
        b.add("no goal yet: pg open --goal \"...\" --step \"...\"");
    } else {
        b.add(&format!("goal: {goal}"));
    }
    if !steps.is_empty() {
        let deferred = steps.iter().filter(|s| s.deferred).count();
        b.add(&format!(
            "steps: {} open, {} done{}",
            open.len(),
            steps.iter().filter(|s| s.done).count(),
            if deferred > 0 { format!(", {deferred} deferred (pg steps --all)") } else { String::new() }
        ));
        // numbered as pg finish --done takes them, the nearest version's first
        let mut cut = false;
        for (n, s) in plan::in_order(&steps).into_iter().take(STEPS_SHOWN) {
            cut |= s.text.chars().count() > STEP_CHARS;
            let taken = crate::kernel::conversations::claim_mark(&facts, &claims, n);
            b.add(&format!("- [ ] {n}. {}{taken}", one_line(&s.text, STEP_CHARS)));
        }
        if open.len() > STEPS_SHOWN {
            b.add(&format!("+{} more: pg steps", open.len() - STEPS_SHOWN));
        }
        if cut {
            b.add("(a step cut short, whole: pg read project)");
        }
    }
    // what the releases and the code have moved past: shown, not changed
    let behind = crate::record::current::left_behind(&index, state, &note, &folders)?;
    if !behind.is_empty() {
        b.add("may be out of date; ask the user, then change it (still right: pg write --confirm goal, step:<n> or <rule id>):");
        for i in behind.iter().take(BEHIND_SHOWN) {
            b.add(&format!("- {}", i.line));
        }
        if behind.len() > BEHIND_SHOWN {
            b.add(&format!("+{} more: pg ls --review", behind.len() - BEHIND_SHOWN));
        }
    }
    // what waits on the user: not asked again, not forgotten
    if !questions.is_empty() {
        b.add(&format!("waiting on the user ({}; answered: pg write --answer <number> \"...\"):", questions.len()));
        for (i, q) in questions.iter().take(QUESTIONS_SHOWN) {
            b.add(&format!("? {}. {}", i + 1, q.text));
        }
        if questions.len() > QUESTIONS_SHOWN {
            b.add(&format!("+{} more: pg steps", questions.len() - QUESTIONS_SHOWN));
        }
    }
    // the project's own skills, by name: read when the work needs one
    crate::project::skills::ensure(project);
    let skills = crate::project::skills::list(project);
    if !skills.is_empty() {
        b.add(&format!("skills ({}; pg read <path>):", skills.len()));
        for s in skills.iter().take(SKILLS_SHOWN) {
            b.add(&format!("- {}: {}", s.path, one_line(&s.about, 80)));
        }
        if skills.len() > SKILLS_SHOWN {
            b.add(&format!("+{} more: pg skill", skills.len() - SKILLS_SHOWN));
        }
    }
    let handoffs = plan::handoffs(&note);
    if let Some(h) = handoffs.first() {
        let more = format!("whole: pg read {}", crate::output::word(&format!("{}:project", project.name)));
        // an earlier one only beside the whole last one: alone it reads as
        // what holds now
        if b.add_both_ends(&format!("last handoff ({})", h.heading), &h.text, &more) {
            for h in handoffs.iter().skip(1).take(EARLIER_HANDOFFS) {
                b.add(&format!("earlier ({}): {}", h.heading, one_line(&h.text, 90)));
            }
        }
    }
    for line in &advice {
        b.add(line);
    }
    if let Some(line) = super::ls::tidy_line(project, state, &index, &folders) {
        b.add(&line);
    }
    let now = now();
    crate::output::mark("brief: before since_last");
    if let Some(line) = arrived(project, state)? {
        b.add(&line);
    }
    if let Some(line) = since_last(cx, project, state, now)? {
        b.add(&line);
    }
    // what the kernel makes of the event log: conversations cut short, this
    // one's work before it was compacted, how the project runs
    let hints = crate::kernel::brief_hints(&facts, HINT_TOKENS);
    for h in &hints {
        b.add(&h.text);
    }
    // no runs here yet (another computer): the commands kept in the project note
    if facts.runs.is_empty()
        && let Some(kept) = note.section(crate::kernel::errors::RECIPE_SECTION)
    {
        let lines: Vec<String> =
            kept.lines().filter_map(|l| l.trim().strip_prefix("- ")).map(|l| l.replace('`', "")).collect();
        if !lines.is_empty() {
            b.add(&format!("how it runs here (project note): {}", lines.join("; ")));
        }
    }
    state.say(&hints.iter().map(|h| h.key.clone()).collect::<Vec<_>>())?;

    // the goal and the work that comes next: a whole plan would match a bit of
    // everything, and take the longer to read for meaning
    let query: String = std::iter::once(goal.as_str())
        .chain(open.iter().take(STEPS_ASKED).map(|s| s.text.as_str()))
        .collect::<Vec<_>>()
        .join(". ");
    if !query.trim().is_empty() {
        crate::output::mark("brief: search");
        // only what holds now: a replaced decision or rule is history
        let mut found: Vec<search::Hit> = search::find(&index, &query)?
            .into_iter()
            .filter(|h| matches!(h.kind, Kind::Rule | Kind::Decision | Kind::Error))
            .filter(|h| {
                if h.kind == Kind::Decision {
                    h.status.is_current()
                        && index.props_at(&h.path)["date"]
                            .as_str()
                            .and_then(crate::output::parse_date)
                            .is_none_or(|at| at <= facts.now)
                } else {
                    h.status != crate::search::RecordStatus::Superseded
                }
            })
            .collect();
        search::weigh_outcomes(&mut found, state);
        // rules first and apart (short and binding, they must not lose their
        // place to decisions), then decisions and errors; each list only what
        // stands near its best match: a long goal touches many notes a little
        let near = |list: Vec<search::Hit>, n: usize| {
            let top = list.first().map(|h| h.score).unwrap_or(0.0);
            list.into_iter().filter(move |h| h.score >= top * RELEVANT_RATIO).take(n)
        };
        let (rules, others): (Vec<search::Hit>, Vec<search::Hit>) =
            found.into_iter().partition(|h| h.kind == Kind::Rule);
        let hits: Vec<search::Hit> = near(rules, RELEVANT_RULES).chain(near(others, RELEVANT)).collect();
        if !hits.is_empty() {
            b.add("matching the goal and steps:");
            let mut stale = crate::code::stale::Staleness::new(&cx.home, project);
            for h in &hits {
                let changed = if stale.check(&index.props_at(&h.path))?.is_some() {
                    " (may be outdated: pg read it)"
                } else {
                    ""
                };
                // the default group of rules says nothing: "r3 rule: ..."
                let place = if h.heading.is_empty() {
                    format!(" {}", h.path.trim_end_matches(".md"))
                } else if h.heading == "General" {
                    String::new()
                } else {
                    format!(" {}", h.heading)
                };
                // text from a page or a tool is named, not put before the
                // agent as the project's own
                let from = match h.kind {
                    Kind::Rule => crate::record::rule_source(&h.text),
                    _ => index.props_at(&h.path)["from"].as_str().filter(|f| crate::record::outside(f)).and_then(|f| {
                        ["a web page", "a tool's output", crate::record::STEERS].into_iter().find(|s| *s == f)
                    }),
                };
                let said = match &from {
                    Some(s) => format!("(from {s}; pg read {})", h.id),
                    None => one_line(&h.text, if h.kind == Kind::Rule { super::hook::say::RULE_CHARS } else { 110 }),
                };
                b.add(&format!("{} {}{place}: {said}{changed}", h.id, h.kind.as_str()));
            }
            state.shown(&hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>())?;
        }
    }
    crate::output::mark("brief: code index");
    if let Some(code) = crate::code::notes::open(&cx.home, project)? {
        crate::output::mark("brief: code part");
        code_part(&mut b, &code, state, &query)?;
        crate::output::mark("brief: code part done");
    }
    if let Some(s) = crate::project::env::summary(project) {
        b.add(&s);
    }
    let rules = index.count("SELECT COUNT(*) FROM chunks WHERE kind = 'rule'");
    let of = |k: &str| index.count(&format!("SELECT COUNT(*) FROM notes WHERE kind = '{k}'"));
    b.add(&format!(
        "memory: {}, {}, {}, {} (pg find <topic>, pg ls)",
        count(rules, "rule"),
        count(of("decision"), "decision"),
        count(of("error"), "error"),
        count(of("note"), "note")
    ));
    // its size, kept a day at a time: what the upkeep saves, in numbers
    Ok(b.out)
}

/// Code lines of the brief: how the tests run (or how they last went),
/// what is changed and not committed, and the code the goal and steps are
/// likely about, with the tests that broke before when it changed.
/// "since the last handoff (2 h ago): 3 commits (fix refund window; ...),
/// files: a, b (+4); new in memory: r7, e12": what moved while no
/// conversation was here.
/// The notes changed outside pg (another computer's sync, a person's
/// editor) since the last handoff: what the next conversation did not see
/// written.
fn arrived(project: &Project, state: &State) -> Result<Option<String>> {
    let since = state.last_finish().unwrap_or(0);
    let all = Index::open(project)?.arrived_since(since)?;
    if all.is_empty() {
        return Ok(None);
    }
    let name = |p: &str| p.trim_end_matches(".md").to_string();
    let changed: Vec<String> = all.iter().filter(|(_, gone)| !gone).map(|(p, _)| name(p)).collect();
    let gone: Vec<String> = all.iter().filter(|(_, gone)| *gone).map(|(p, _)| name(p)).collect();
    let few = |v: &[String]| {
        let more = v.len().saturating_sub(6);
        format!(
            "{}{}",
            v.iter().take(6).cloned().collect::<Vec<_>>().join(", "),
            if more > 0 { format!(" +{more}") } else { String::new() }
        )
    };
    let mut parts = Vec::new();
    if !changed.is_empty() {
        parts.push(few(&changed));
    }
    if !gone.is_empty() {
        parts.push(format!("taken out: {}", few(&gone)));
    }
    Ok(Some(format!(
        "changed outside pg since the last handoff (another computer or an editor; pg read them): {}",
        parts.join("; ")
    )))
}

fn since_last(cx: &Context, project: &Project, state: &State, now: i64) -> Result<Option<String>> {
    let Some(at) = state.last_finish() else { return Ok(None) };
    let mut parts = Vec::new();
    let (mut subjects, mut files) = (Vec::new(), Vec::new());
    let scope = crate::project::personal::ProjectBoundary::new(&cx.home.root);
    for f in cx.code_dirs(project) {
        // git counts the second it is given: commits strictly after the handoff
        let (s, fs) = git::since(&f, at + 1, &scope);
        subjects.extend(s);
        files.extend(fs);
    }
    if !subjects.is_empty() {
        let shown: Vec<String> = subjects.iter().take(3).map(|s| one_line(s, 50)).collect();
        let more = if subjects.len() > 3 { "; ..." } else { "" };
        parts.push(format!("{} ({}{more})", count(subjects.len() as i64, "commit"), shown.join("; ")));
    }
    if !files.is_empty() {
        let more = files.len().saturating_sub(5);
        let shown = files.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        parts.push(format!("files: {shown}{}", if more > 0 { format!(" (+{more})") } else { String::new() }));
    }
    let written = state.written_since(at)?;
    if !written.is_empty() {
        parts.push(format!("new in memory: {}", written.iter().take(8).cloned().collect::<Vec<_>>().join(", ")));
    }
    Ok((!parts.is_empty()).then(|| format!("since the last handoff ({}): {}", ago(at, now), parts.join("; "))))
}

/// The libraries the goal and steps name, at the versions used here, and
/// those upgraded since the last brief with what changed in what the code
/// calls.
fn libraries_part(b: &mut Budget, code: &CodeIndex, query: &str) {
    let dirs: Vec<std::path::PathBuf> = code.folders.iter().map(|f| f.dir.clone()).collect();
    let home = crate::project::Home::locate();
    let called = code.called().unwrap_or_default();
    for line in crate::libs::upgrades(&home, &dirs, &called).unwrap_or_default() {
        b.add(&line);
    }
    let deps = crate::libs::of_folders(&dirs);
    let words: Vec<&str> =
        query.split(|c: char| c.is_whitespace() || c == ',' || c == '.' || c == '(' || c == ')').collect();
    let named: Vec<String> = deps
        .iter()
        .filter(|d| d.direct && words.iter().any(|w| w.chars().count() >= 3 && d.named_by(w)))
        .map(|d| format!("{} {}", d.name, d.version))
        .collect();
    if let Some(first) = deps.iter().find(|d| named.iter().any(|n| n.starts_with(&format!("{} ", d.name)))) {
        b.add(&format!(
            "libraries: {} (their real API at these versions: pg find \"{} <name>\")",
            named.join(", "),
            first.code_name()
        ));
    }
}

/// Adds to each likely file's score how central its code is to the work:
/// personalized PageRank over the call graph, starting from the changed
/// code and from the code closest in meaning (its score as the weight).
fn central(
    code: &CodeIndex,
    best: &mut [(String, String, String, f32)],
    changes: &[work::Change],
    weight: f32,
) -> Result<()> {
    let (nodes, edges) = code.call_graph()?;
    if nodes.is_empty() || edges.is_empty() {
        return Ok(());
    }
    let mut personal = vec![0.0f64; nodes.len()];
    for (i, (folder, path, qualified)) in nodes.iter().enumerate() {
        if let Some(e) = best.iter().find(|e| e.0 == *folder && e.1 == *path && e.2 == *qualified) {
            personal[i] += e.3.max(0.0) as f64;
        }
        if changes.iter().any(|c| c.folder == *folder && c.path == *path) {
            personal[i] += 0.5;
        }
    }
    let rank = crate::kernel::rank::pagerank(nodes.len(), &edges, &personal, 0.85, 30);
    // a file: its most central symbol
    let mut by_file: std::collections::HashMap<(&str, &str), f64> = std::collections::HashMap::new();
    for (i, (folder, path, _)) in nodes.iter().enumerate() {
        let e = by_file.entry((folder.as_str(), path.as_str())).or_insert(0.0);
        *e = e.max(rank[i]);
    }
    let max = best.iter().filter_map(|e| by_file.get(&(e.0.as_str(), e.1.as_str()))).copied().fold(0.0, f64::max);
    if max <= 0.0 {
        return Ok(());
    }
    for e in best.iter_mut() {
        let r = by_file.get(&(e.0.as_str(), e.1.as_str())).copied().unwrap_or(0.0);
        e.3 += weight * (r / max) as f32;
    }
    Ok(())
}

fn code_part(b: &mut Budget, code: &CodeIndex, state: &State, query: &str) -> Result<()> {
    let stack: Vec<String> = code.folders.iter().flat_map(|f| work::stack(code, &f.dir)).collect();
    if !stack.is_empty() {
        b.add(&format!("stack: {}", stack.join("; ")));
    }
    libraries_part(b, code, query);
    // the last run that ran tests (not a script or an API call)
    let last_tests = state.runs(None, 30)?.into_iter().find(|r| r.passed > 0 || !r.failing.is_empty());
    match last_tests {
        Some(r) => b.add(&format!("tests: {} (again: pg run -- {})", testrun::describe(&r), r.command)),
        None => match code.folders.iter().find_map(|f| work::test_command(code, &f.dir)) {
            Some(cmd) => b.add(&format!("tests: pg run -- {cmd}")),
            None => true,
        },
    };
    let changes = work::changed(code)?;
    if !changes.is_empty() {
        let more = changes.len().saturating_sub(LIKELY);
        let shown: Vec<String> = changes.iter().take(LIKELY).map(|c| c.show(code)).collect();
        b.add(&format!(
            "not committed: {}{}",
            shown.join(", "),
            if more > 0 { format!(" (+{more})") } else { String::new() }
        ));
    }
    if query.trim().is_empty() {
        return Ok(());
    }
    // by meaning, by name, and a little for what is being changed now
    let words: Vec<String> = crate::search::words_of(query).into_iter().filter(|w| w.chars().count() >= 4).collect();
    let mut best: Vec<(String, String, String, f32)> = Vec::new(); // folder, path, symbol, score
    for (s, sim) in code.nearest(query, 40)? {
        let name = s.name.to_lowercase();
        let by_name = if words.iter().any(|w| name.contains(w.as_str())) { 0.25 } else { 0.0 };
        let changing = if changes.iter().any(|c| c.path == s.path) { 0.1 } else { 0.0 };
        let score = sim + by_name + changing;
        match best.iter_mut().find(|e| e.0 == s.folder && e.1 == s.path) {
            Some(e) if e.3 >= score => {}
            Some(e) => *e = (s.folder.clone(), s.path.clone(), s.qualified.clone(), score),
            None => best.push((s.folder.clone(), s.path.clone(), s.qualified.clone(), score)),
        }
    }
    // how central each is to the work: what the changed code and the code
    // nearest the goal call, and what calls them (kernel/rank.rs)
    let weight = std::env::var("PG_RANK").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(CENTRAL);
    if weight > 0.0 {
        central(code, &mut best, &changes, weight)?;
    }
    best.sort_by(|a, b| b.3.total_cmp(&a.3));
    let top = best.first().map(|e| e.3).unwrap_or(0.0);
    best.retain(|e| e.3 >= LIKELY_MIN && e.3 >= top * 0.8);
    if best.is_empty() {
        docs_part(b, code, query);
        return Ok(());
    }
    let shown: Vec<String> =
        best.iter().take(LIKELY).map(|(f, p, s, _)| format!("{}#{s}", code.display(f, p))).collect();
    b.add(&format!("likely code: {}", shown.join(", ")));
    docs_part(b, code, query);
    let first = best.first().map(|(f, p, _, _)| (code.folders.iter().find(|x| x.key == *f), p.as_str()));
    if let Some((Some(folder), path)) = first
        && let Some(cmd) = work::test_command(code, &folder.dir)
        && let Some(narrow) = work::narrow_test(cmd, &folder.dir, path)
    {
        b.add(&format!("its tests first: pg run -- {narrow}"));
    }
    let files: Vec<String> = best.iter().take(LIKELY).map(|(f, p, _, _)| code.display(f, p)).collect();
    let broke = testrun::broken_by(&state.runs(None, 100)?, &files);
    if !broke.is_empty() {
        b.add(&format!("tests that broke before when it changed: {}", broke.join(", ")));
    }
    if let Some((folder, path, _, _)) = best.first()
        && let Some(f) = code.folders.iter().find(|f| f.key == *folder)
        && let Some(with) = git::changed_together(&f.dir, TOGETHER_COMMITS).remove(path)
    {
        let with: Vec<String> =
            with.into_iter().filter(|(p, _)| code.allows_path(folder, p)).take(3).map(|(p, _)| p).collect();
        if !with.is_empty() {
            b.add(&format!("{} usually changes with: {}", code.display(folder, path), with.join(", ")));
        }
    }
    Ok(())
}

/// The sections of the project's documents the work is about: where to read.
fn docs_part(b: &mut Budget, code: &CodeIndex, query: &str) {
    let docs = super::find::docs_about(code, query, 2);
    if !docs.is_empty() {
        let shown: Vec<String> = docs
            .iter()
            .map(|s| format!("{}#{} ({}-{})", code.display(&s.folder, &s.path), s.qualified, s.start, s.end))
            .collect();
        b.add(&format!("docs: {}", shown.join(", ")));
    }
}

/// Where the project's code is: the linked folder at or above this one,
/// else this folder.
pub fn work_folder(cx: &Context, project: &str) -> String {
    Links::load(&cx.home).code_folder(&cx.cwd, project).unwrap_or_else(|| cx.cwd.to_string_lossy().into_owned())
}

fn open_steps(project: Option<&Project>) -> i64 {
    project
        .and_then(|p| files::read_text(&p.note_file(plan::FILE)).ok())
        .map(|t| plan::steps(&Note::parse(&t)).iter().filter(|s| s.open()).count() as i64)
        .unwrap_or(0)
}
