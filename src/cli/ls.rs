//! pg ls: what is where.
//!
//! Without a path: the projects (in a project: its notes). With a project
//! or a folder of notes: its folders and notes, each note with its id,
//! type and first line. With a folder or a file of the code (or --code):
//! the map of the code, its files and their functions, the notes about
//! them marked. --changed: what changed in the code since the last commit
//! and what it reaches. --todo: the to-dos of every note; --due: the due
//! dates.

use super::{Context, NOT_FOUND, fail};
use crate::index::Index;
use crate::note::{Kind, Note};
use crate::output::{Budget, count, date, one_line};
use crate::project::{Project, files, scan};
use crate::state::links::Links;
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {
    /// List managed files and stable references in the selected project
    #[arg(long, conflicts_with_all = ["user","code","todo","due","changed","path"])]
    files: bool,
    /// List personal memory (about the user, in every project), optionally by category
    #[arg(long, conflicts_with_all = ["code", "todo", "all", "due", "changed"])]
    pub(super) user: bool,
    /// What may be out of date, for the user to settle: a goal, steps and rules the code moved past, several decisions on one subject; with --user: guesses to confirm and notes that say the same
    #[arg(long, conflicts_with_all = ["code","todo","due","changed","files","path"])]
    review: bool,
    /// A project, a folder of notes (project/folder), or a folder or file of the code
    path: Option<String>,
    /// The map of the project's code (all of it, or the folder or file given)
    #[arg(long)]
    code: bool,
    /// The to-dos (- [ ] lines) of every note, numbered as pg write --check takes them
    #[arg(long, conflicts_with_all = ["code", "due"])]
    todo: bool,
    /// With --todo: the done ones too
    #[arg(long, requires = "todo")]
    all: bool,
    /// The notes with a due date, the past ones first
    #[arg(long, conflicts_with = "code")]
    due: bool,
    /// What changed in the code since the last commit and what it reaches: callers not updated, the tests to run
    #[arg(long, conflicts_with_all = ["code", "todo", "due"])]
    changed: bool,
    /// Records a message of the user would not bring yet, the newest first: how they would ask is missing
    #[arg(long, conflicts_with_all = ["code", "todo", "due", "changed", "user", "files", "path", "given", "review"])]
    unasked: bool,
    /// The notes the hooks gave lately and why (a wrong one: pg write --mute <id>)
    #[arg(long, conflicts_with_all = ["code", "todo", "due", "changed", "user", "files", "path"])]
    given: bool,
}

impl Args {
    pub(super) fn owner_file_operation(&self) -> bool {
        self.files
    }
    pub(super) fn run_user(self, home: &crate::project::Home, budget: usize) -> Result<()> {
        if self.review {
            return super::personal::review(home);
        }
        super::personal::scoped_list(home, budget, self.path)
    }
}

/// What may be out of date, for the user to settle. Nothing is changed.
fn review(cx: &Context) -> Result<()> {
    use crate::record::current;
    let project = cx.need_project()?;
    let index = Index::open(project)?;
    let state = crate::state::State::open(project)?;
    let note =
        files::read_text(&project.note_file(crate::project::plan::FILE)).map(|t| Note::parse(&t)).unwrap_or_default();
    let mut b = Budget::new(cx.budget);
    let behind = current::left_behind(&index, &state, &note, &cx.code_dirs(project))?;
    let subjects = current::one_subject(&index, &state)?;
    let long = current::long(&index)?;
    let planned = current::planned(&index, &state, &cx.code_dirs(project))?;
    if behind.is_empty() && subjects.is_empty() && long.is_empty() && planned.is_empty() {
        println!("nothing to settle");
        return Ok(());
    }
    b.add("for the user to settle; nothing is changed by itself (still right as it is: pg write --confirm <the ids>, such as goal, step:4, r2 or d3,d8):");
    let all: Vec<_> = behind.iter().chain(&subjects).collect();
    let shown = all.iter().take_while(|i| b.add(&format!("- {}", i.line))).count();
    if shown < all.len() {
        println!("{}{} more: pg ls --review --budget {}", b.out, all.len() - shown, cx.budget * 2);
        return Ok(());
    }
    if !planned.is_empty() {
        b.add(&format!(
            "- {} about nothing but versions released since: where they planned those releases they are history now: pg rm <id> (kept in .archive); one that still holds: pg write --confirm <id>",
            count(planned.len() as i64, "decision")
        ));
        let shown = planned.iter().take_while(|i| b.add(&format!("  {}", i.line))).count();
        if shown < planned.len() {
            println!("{}{} more: pg ls --review --budget {}", b.out, planned.len() - shown, cx.budget * 2);
            return Ok(());
        }
    }
    if !long.is_empty() {
        b.add(&format!(
            "- {} longer than one sentence or two: {}. Shorter, with the reason in --why: pg write --decision \"...\" --why \"...\" --supersedes <id>",
            count(long.len() as i64, "decision"),
            long.iter().take(12).cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    print!("{}", b.out);
    Ok(())
}

/// Records written down at a time.
const UNASKED: usize = 25;

/// The records in force without a way the user asks for them.
fn unasked(cx: &Context) -> Result<()> {
    let project = cx.need_project()?;
    let all = without_a_question(project)?;
    if all.is_empty() {
        println!("every record has a way the user asks for it");
        return Ok(());
    }
    let mut b = Budget::new(cx.budget.max(2500));
    b.add(&format!(
        "{} without a way the user asks for them. For each of these write two short sentences the user would type when it should come up: in their words and language, not the record's, from two sides (a wish, a symptom). All at once, to: pg write --asked - as lines \"d4 | first | second\"",
        count(all.len() as i64, "record")
    ));
    for (id, text) in all.iter().take(UNASKED) {
        if !b.add(&format!("{id}: {}", one_line(text, 220))) {
            break;
        }
    }
    print!("{}", b.out);
    Ok(())
}

/// Said once a week: what would make this memory easier to find things in.
pub(super) fn tidy_line(
    project: &Project,
    state: &crate::state::State,
    index: &Index,
    folders: &[std::path::PathBuf],
) -> Option<String> {
    use crate::record::current;
    let subjects = current::one_subject(index, state).map_or(0, |l| l.len());
    let long = current::long(index).map_or(0, |l| l.len());
    let unasked = without_a_question(project).map_or(0, |l| l.len());
    let planned = current::planned(index, state, folders).map_or(0, |l| l.len());
    if subjects < SUBJECTS && long < LONG_ONES && planned < LONG_ONES && unasked < UNASKED / 2 {
        return None;
    }
    let week = crate::output::now() / (7 * 86_400);
    if !state.claim(&format!("tidy:{week}"), "said").ok()? {
        return None;
    }
    let mut parts = Vec::new();
    if subjects > 0 {
        parts.push(format!("{} with several decisions in force", count(subjects as i64, "subject")));
    }
    if planned > 0 {
        parts.push(format!("{} about releases that are out", count(planned as i64, "decision")));
    }
    if long > 0 {
        parts.push(format!("{} too long to be found well", count(long as i64, "decision")));
    }
    let mut line = String::from("this memory would be easier to use after some tidying: ");
    line.push_str(&parts.join(", "));
    if !parts.is_empty() {
        line.push_str(" (pg ls --review)");
    }
    if unasked > 0 {
        line.push_str(&format!(
            "{}{} that do not come with the user's messages yet (pg ls --unasked)",
            if parts.is_empty() { "" } else { "; " },
            count(unasked as i64, "record")
        ));
    }
    line.push_str(". Offer it to the user once the work at hand is done");
    Some(line)
}

/// Fewer than these are not worth a word.
const SUBJECTS: usize = 3;
const LONG_ONES: usize = 5;

pub fn without_a_question(project: &Project) -> Result<Vec<(String, String)>> {
    let index = Index::open(project)?;
    let mut st = index.db.prepare(&format!(
        "SELECT c.ref, c.title, c.text, {}, c.kind FROM chunks c JOIN notes n ON n.path = c.path
         WHERE c.asks_for IS NULL AND c.kind IN ('rule', 'decision', 'error', 'note') AND c.ref <> ''
           AND NOT EXISTS (SELECT 1 FROM chunks q WHERE q.path = c.path AND q.asks_for IN
               (SELECT rowid FROM chunks o WHERE o.path = c.path AND o.ref = c.ref))
         GROUP BY c.path, c.ref ORDER BY n.mtime DESC, c.rowid DESC",
        crate::search::INDEX_STATUS
    ))?;
    let rows = st.query_map([], |r| {
        let kind: String = r.get(4)?;
        let (title, text): (String, String) = (r.get(1)?, r.get(2)?);
        let status: Option<String> = r.get(3)?;
        Ok((r.get::<_, String>(0)?, if kind == "note" { format!("{title}: {text}") } else { text }, status))
    })?;
    let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let holds = |s: &Option<String>| crate::search::RecordStatus::from_props(s.as_deref().unwrap_or("")).is_current();
    Ok(rows.into_iter().filter(|r| holds(&r.2)).map(|(id, text, _)| (id, text)).collect())
}

/// What the hooks gave, newest first, each with why.
fn given(cx: &Context) -> Result<()> {
    let project = cx.need_project()?;
    let muted = files::read_text(&project.note_file(crate::project::plan::FILE))
        .map(|t| crate::project::plan::muted(&Note::parse(&t)))
        .unwrap_or_default();
    let log = crate::state::State::open(project)?.given_log();
    let mut b = Budget::new(cx.budget);
    if log.is_empty() {
        b.add("the hooks gave no note here yet (pg setup hooks)");
    } else {
        b.add("given by the hooks, newest first (a wrong one: pg write --mute <id>):");
    }
    let now = crate::output::now();
    for (at, id, why) in log.iter().rev() {
        let mute = if muted.contains(id) { " (muted)" } else { "" };
        if !b.add(&format!("{id}{mute}: {why}, {}", crate::output::ago(*at, now))) {
            break;
        }
    }
    let others: Vec<&str> =
        muted.iter().filter(|m| !log.iter().any(|(_, id, _)| id == *m)).map(String::as_str).collect();
    if !others.is_empty() {
        b.add(&format!("also muted: {}", others.join(", ")));
    }
    print!("{}", b.out);
    Ok(())
}

pub fn run(cx: &Context, mut a: Args) -> Result<()> {
    // as Windows writes a path
    a.path = a.path.map(|p| p.replace('\\', "/"));
    if a.files {
        return crate::project::assets::show(cx.need_project()?, None, cx.budget);
    }
    if a.changed {
        return super::ripple::changes(cx);
    }
    if a.given {
        return given(cx);
    }
    if a.review {
        return review(cx);
    }
    if a.unasked {
        return unasked(cx);
    }
    if a.todo {
        return todos(cx, a.all);
    }
    if a.due {
        return dues(cx);
    }
    if a.code {
        return super::tree::run(cx, super::tree::Args { path: a.path });
    }
    // a folder or a file of the code, not of the notes: its map
    if let (Some(path), Some(project)) = (&a.path, &cx.project) {
        let p = path.trim_matches('/');
        let first = p.split('/').next().unwrap_or(p);
        let memory = cx.home.project(first).is_some()
            || project.dir.join(p).exists()
            || project.dir.join(format!("{p}.md")).exists();
        if !memory && is_code(cx, project, p) {
            return super::tree::run(cx, super::tree::Args { path: a.path });
        }
    }
    let (project, folder) = match (&a.path, &cx.project) {
        (None, None) => return list_projects(cx),
        (None, Some(p)) => (p.clone(), String::new()),
        (Some(path), current) => {
            let path = path.trim_matches('/');
            let (first, rest) = path.split_once('/').unwrap_or((path, ""));
            match cx.home.project(first) {
                Some(p) if current.as_ref().is_none_or(|c| !c.dir.join(first).is_dir()) => (p, rest.to_string()),
                _ => match current {
                    Some(c) => (c.clone(), path.to_string()),
                    None => {
                        return Err(fail(NOT_FOUND, format!("no project {first:?} (pg ls lists them)")));
                    }
                },
            }
        }
    };
    if folder.trim_end_matches(".md") == crate::record::RULES_FILE.trim_end_matches(".md") {
        return list_rules(cx, &project);
    }
    list_folder(cx, &project, &folder)
}

/// Every rule in force, a line each.
fn list_rules(cx: &Context, project: &Project) -> Result<()> {
    let rules = Index::open(project)?.pieces_of(Kind::Rule)?;
    println!("ok {}: {}", project.name, count(rules.len() as i64, "rule"));
    let lines = rules.iter().map(|r| format!("{}  {}", r.id, one_line(&r.text, 150))).collect();
    print_within(cx, lines, &format!("pg ls {}/rules", project.name));
    Ok(())
}

/// The lines that fit, and how many more there are with the way to them.
fn print_within(cx: &Context, lines: Vec<String>, command: &str) {
    let mut b = Budget::new(cx.budget);
    let shown = lines.iter().take_while(|l| b.add(l)).count();
    print!("{}", b.out);
    if shown < lines.len() {
        println!("+{} more: {command} --budget {}", lines.len() - shown, cx.budget * 3);
    }
}

/// Whether a path is a folder or file of the project's code.
fn is_code(cx: &Context, project: &Project, path: &str) -> bool {
    if cx.cwd.join(path).exists() {
        return true;
    }
    Links::load(&cx.home).folders_of(&project.name).iter().any(|f| std::path::Path::new(f).join(path).exists())
}

/// Every open to-do of the project's notes (the project note's steps are
/// pg steps), as "n4.2  text  (folder/note)".
fn todos(cx: &Context, all: bool) -> Result<()> {
    let project = cx.need_project()?;
    let index = Index::open(project)?;
    let mut b = Budget::new(cx.budget);
    let mut open = 0;
    let mut lines = Vec::new();
    for row in index.notes()? {
        if row.path == crate::project::plan::FILE {
            continue;
        }
        let Ok(text) = files::read_text(&project.dir.join(&row.path)) else { continue };
        let note = Note::parse(&text);
        let id = if row.id.is_empty() { row.path.trim_end_matches(".md").to_string() } else { row.id.clone() };
        for t in crate::project::items::todos(&note.body) {
            if t.done && !all {
                continue;
            }
            open += usize::from(!t.done);
            lines.push(format!(
                "{} {id}.{}  {}  ({})",
                if t.done { "[x]" } else { "[ ]" },
                t.number,
                one_line(&t.text, 90),
                row.path.trim_end_matches(".md")
            ));
        }
    }
    if lines.is_empty() {
        println!("no to-dos in the notes of {} (a \"- [ ] ...\" line in a note is one)", project.name);
        return Ok(());
    }
    b.add(&format!("to-dos of {}: {open} open (done: pg write --check <id>.<number>)", project.name));
    for l in lines {
        if !b.add(&l) {
            break;
        }
    }
    print!("{}", b.out);
    Ok(())
}

/// The notes with a due date: past, today, coming.
fn dues(cx: &Context) -> Result<()> {
    use crate::project::items::{days_left, when};
    let project = cx.need_project()?;
    let index = Index::open(project)?;
    let mut due: Vec<(i64, String, String, String)> = Vec::new(); // days, date, id, title
    for kind in
        [crate::note::Kind::Note, crate::note::Kind::Decision, crate::note::Kind::Error, crate::note::Kind::Project]
    {
        for n in index.notes_of(kind)? {
            let Some(d) = n.props.get("due").and_then(|v| v.as_str()) else { continue };
            let Some(left) = days_left(d) else { continue };
            let title = n.props.get("title").and_then(|v| v.as_str()).unwrap_or(&n.path).to_string();
            due.push((left, d.to_string(), n.id.clone(), title));
        }
    }
    if due.is_empty() {
        println!("no due dates in {} (pg write <note> --due 2026-12-01 gives one)", project.name);
        return Ok(());
    }
    due.sort();
    let mut b = Budget::new(cx.budget);
    let past = due.iter().filter(|d| d.0 < 0).count();
    b.add(&format!("due dates of {}: {past} past, {} coming", project.name, due.len() - past));
    for (left, date, id, title) in &due {
        b.add(&format!(
            "{} {date} ({})  {id}  {}",
            if *left < 0 { "!" } else { "-" },
            when(*left),
            one_line(title, 80)
        ));
    }
    print!("{}", b.out);
    Ok(())
}

fn list_projects(cx: &Context) -> Result<()> {
    let projects = cx.home.projects();
    if projects.is_empty() {
        println!("no projects yet: pg open <name> starts one");
        return Ok(());
    }
    let mut b = Budget::new(cx.budget);
    b.add(&format!("ok {}", count(projects.len() as i64, "project")));
    for p in projects {
        let notes = scan::notes(&p.dir);
        let last = notes.iter().map(|n| n.mtime).max().map(|ns| date(ns / 1_000_000_000)).unwrap_or_default();
        b.add(&format!(
            "{}  {}{}",
            p.name,
            count(notes.len() as i64, "note"),
            if last.is_empty() { String::new() } else { format!(", last change {last}") }
        ));
    }
    if let Some(l) = super::personal::count_line(&cx.home) {
        b.add(&l);
    }
    print!("{}", b.out);
    Ok(())
}

fn list_folder(cx: &Context, project: &Project, folder: &str) -> Result<()> {
    let dir = project.dir.join(folder);
    if !dir.is_dir() {
        return Err(fail(NOT_FOUND, format!("no folder {folder:?} in {} (pg ls {})", project.name, project.name)));
    }
    let index = Index::open(project)?;
    let prefix = if folder.is_empty() { String::new() } else { format!("{folder}/") };
    let mut b = Budget::new(cx.budget);
    let here = if folder.is_empty() { project.name.clone() } else { format!("{}/{folder}", project.name) };
    b.add(&format!("ok {here}"));
    if folder.is_empty() {
        if let Some(s) = crate::project::env::summary(project) {
            b.add(&s);
        }
        let code = Links::load(&cx.home).folders_of(&project.name);
        if !code.is_empty() {
            b.add(&format!("code: {}", code.join(", ")));
        }
        if let Some(l) = super::personal::count_line(&cx.home) {
            b.add(&l);
        }
    }
    for sub in scan::folders(&dir) {
        if !sub.contains('/') {
            let n = scan::notes(&dir.join(&sub)).len();
            b.add(&format!("{sub}/  {}", count(n as i64, "note")));
        }
    }
    let rules = index.pieces_of(Kind::Rule)?.len();
    let mut notes = Vec::new();
    for row in index.notes()? {
        let Some(name) = row.path.strip_prefix(&prefix) else {
            continue;
        };
        if name.contains('/') {
            continue;
        }
        if row.path == crate::record::RULES_FILE && rules > 0 {
            notes.push(format!("rules  {} (each: pg ls rules)", count(rules as i64, "rule")));
            continue;
        }
        let first = files::read_text(&project.dir.join(&row.path))
            .map(|t| {
                let note = Note::parse(&t);
                let about = note.props.text("description").filter(|d| !d.trim().is_empty());
                one_line(about.unwrap_or(&note.body), 70)
            })
            .unwrap_or_default();
        // (p and a number is a note about the user: this one is "project")
        let id = if row.id.is_empty() || row.kind == Kind::Project { "-".to_string() } else { row.id.clone() };
        notes.push(format!("{}  {id} {}  {first}", name.trim_end_matches(".md"), row.kind.as_str()));
    }
    let fit = notes.iter().take_while(|l| b.add(l)).count();
    print!("{}", b.out);
    if fit < notes.len() {
        println!("+{} more: pg ls {here} --budget {}", notes.len() - fit, cx.budget * 3);
    }
    Ok(())
}
