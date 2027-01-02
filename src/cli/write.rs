//! pg write: create or update a note, a folder or a project.
//!
//! ```text
//! pg write physics/collisions "Use swept AABB."   note in the current project
//! pg write physics/                               folder
//! pg write game-engine/                           project (when none is current)
//! pg write shop/payments/refunds "..."            note in another project
//!
//! pg write --rule "Amounts are int64 kuruş, never float" --group Money
//! pg write --decision "Discounts apply before VAT" --why "finance asked"
//! pg write --error "catalog checksum mismatch" --cause "CRLF on Windows" --fix "normalise line endings"
//! ```
//!
//! Rules, decisions and errors go to their place in the project with their
//! fields, and are never written twice (see record/).
//!
//! pg write --secret "Npm Api" <value>   a secret, by its title, to the
//! project's env file: never shown again, used by pg run as $NPM_API.
//! Secrets in any other text are masked and not kept: they need a title.
//!
//! pg write --tell "I am changing refund.go"   for the other conversations here
//! pg write --ask "Which address goes on the invoices?"   a question for the user
//! pg write --answer 2 "The registered office"   question 2 answered

use super::{Context, NOT_FOUND, USAGE, fail};
use crate::index::update_note;
use crate::note::{Kind, Note, rule_line};
use crate::project::{Project, check_name, plan};
use crate::record::{self, DecisionInput, ErrorInput, Written};
use crate::safe::{self, Inside};
use crate::state::State;
use anyhow::Result;
use std::io::Read;

#[derive(clap::Args)]
pub struct Args {
    /// Keep something about the user in personal memory, the same in every project (or edit a note there by its id)
    #[arg(long, conflicts_with_all = ["append","attach","secret","rule","group","decision","alternatives","supersedes","from","error","cause","fix","files","confirm","due","check","tell","ask","answer","mute","unmute","only_on"])]
    pub(super) user: bool,
    /// With --user: what you concluded yourself, not the user's own word; asked about later, not followed as a rule
    #[arg(long, requires = "user", conflicts_with = "origin")]
    guess: bool,
    /// With --user: bring it right before this command ("git push", "npm publish"; several: a,b)
    #[arg(long, requires = "user", value_name = "COMMAND")]
    before: Option<String>,
    /// With --before: the user called it very important; the command stops once until the note is read
    #[arg(long, requires = "before")]
    must: bool,
    /// With --before: the command waits until the user has written again (it sees what a line runs, not what a script does: no firewall)
    #[arg(long, requires = "before", conflicts_with = "must")]
    ask_first: bool,
    /// Where a User note comes from, in a few words (default: said in a conversation)
    #[arg(long, requires = "user")]
    source: Option<String>,
    /// Allow an explicit User category, for example Writing/Reviews
    #[arg(long, requires = "user")]
    category: Option<String>,
    /// Mark a User note as stated (default) or inferred
    #[arg(long, requires = "user", value_enum)]
    origin: Option<crate::project::personal::Origin>,
    /// A note path, folder/ or project/
    path: Option<String>,

    /// The note's text ("-" reads it from stdin)
    #[arg(value_parser = super::text_value)]
    text: Vec<String>,

    /// Add the text at the end instead of replacing the body
    #[arg(long, help_heading = "Notes and files")]
    append: bool,

    /// Replace the text even where that drops rules, steps or handoffs
    #[arg(long, conflicts_with = "append", help_heading = "Notes and files")]
    replace: bool,

    /// The text of a file as the note, or a file (picture, PDF, workbook...) kept with it; give it again for more files
    #[arg(long, value_name = "FILE", help_heading = "Notes and files")]
    file: Vec<std::path::PathBuf>,

    /// Keep the file itself with the note, even for text
    #[arg(long, requires = "file", help_heading = "Notes and files")]
    attach: bool,

    /// Keep a key under this title in the project's env file. Without a value a window opens for the user to paste
    /// it, and you never see it (--description says there what it is for); "-" reads it from stdin
    #[arg(long, value_name = "TITLE", conflicts_with_all = ["rule", "decision", "error"], help_heading = "Project secrets")]
    secret: Option<String>,

    /// With --secret: put a key this project has into the env files of these projects too (shop,engine); its value
    /// is never shown
    #[arg(long, value_name = "PROJECTS", value_delimiter = ',', requires = "secret", help_heading = "Project secrets")]
    to: Vec<String>,

    /// Record a rule (to rules.md)
    #[arg(long, value_name = "TEXT", conflicts_with_all = ["decision", "error"], allow_hyphen_values = true, help_heading = "Rules and decisions")]
    rule: Option<String>,

    /// The rule's group in rules.md (default: General)
    #[arg(long, requires = "rule", help_heading = "Rules and decisions")]
    group: Option<String>,

    /// Record a decision (to decisions/)
    #[arg(
        long,
        value_name = "TEXT",
        conflicts_with = "error",
        allow_hyphen_values = true,
        help_heading = "Rules and decisions"
    )]
    decision: Option<String>,

    /// Keep a decision in the words as they were typed
    #[arg(long, requires = "decision", help_heading = "Rules and decisions")]
    as_said: bool,

    /// Why it was decided
    #[arg(long, allow_hyphen_values = true, help_heading = "Rules and decisions")]
    why: Option<String>,

    /// What else was considered
    #[arg(long, requires = "decision", allow_hyphen_values = true, help_heading = "Rules and decisions")]
    alternatives: Option<String>,

    /// Replace a rule or decision by ID and keep its history
    #[arg(long, value_name = "ID", help_heading = "Rules and decisions")]
    supersedes: Option<String>,

    /// Mark the source. The next brief shows only the title for web and tool records
    #[arg(long, value_name = "SOURCE", value_parser = ["user", "agent", "web", "tool"], help_heading = "Record details")]
    from: Option<String>,

    /// What a note or a stored file is about, for search and lists ("" takes it off)
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true, conflicts_with_all = ["user", "rule", "decision", "error"], help_heading = "Notes and files")]
    description: Option<String>,

    /// How the user would bring it up, in their words and language ("the disk is full"): a message like it brings
    /// this record. Give two, from two sides. With an id for one that is there; "-" alone reads lines "d4 | ... | ..."
    #[arg(long, value_name = "SENTENCE", allow_hyphen_values = true, help_heading = "Record details")]
    asked: Vec<String>,

    /// A short title (default: the first sentence)
    #[arg(long, allow_hyphen_values = true, help_heading = "Record details")]
    title: Option<String>,

    /// Record an error: the error line as printed (to errors/)
    #[arg(long, value_name = "LINE", allow_hyphen_values = true, help_heading = "Errors and fixes")]
    error: Option<String>,

    /// What caused the error
    #[arg(long, requires = "error", allow_hyphen_values = true, help_heading = "Errors and fixes")]
    cause: Option<String>,

    /// How it was fixed
    #[arg(long, requires = "error", allow_hyphen_values = true, help_heading = "Errors and fixes")]
    fix: Option<String>,

    /// Files the error is about, comma separated
    #[arg(long, value_delimiter = ',', requires = "error", help_heading = "Errors and fixes")]
    files: Vec<String>,

    /// Confirm an outdated record still applies to the current code
    #[arg(long, value_name = "ID", conflicts_with_all = ["rule", "decision", "error", "secret"], help_heading = "Record details")]
    confirm: Option<String>,

    /// Set a due date (YYYY-MM-DD, +7d, +2w) or clear it with none
    #[arg(long, value_name = "DATE", help_heading = "Notes and files")]
    due: Option<String>,

    /// Tick off a to-do: <note id>.<number> as pg ls --todo gives it (n4.2); several with commas
    #[arg(long, value_name = "TODO", value_delimiter = ',', conflicts_with_all = ["rule", "decision", "error", "secret"], help_heading = "Notes and files")]
    check: Vec<String>,

    /// Tell other conversations here once, at their next pg command (it waits for the next one when none is here)
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true, conflicts_with_all = ["rule", "decision", "error", "secret"], help_heading = "Conversations")]
    tell: Option<String>,

    /// Do not give this note or rule unasked again (hooks, the brief); it stays, and pg find finds it
    #[arg(long, value_name = "ID", conflicts_with_all = ["unmute", "tell"], help_heading = "Conversations")]
    mute: Option<String>,

    /// Give this note or rule unasked on one system only (any: on all again)
    #[arg(long, value_name = "SYSTEM", value_parser = ["linux", "macos", "windows", "any"], conflicts_with_all = ["rule", "decision", "error", "secret", "tell", "mute"], help_heading = "Conversations")]
    only_on: Option<String>,

    /// Let a muted note or rule be given again
    #[arg(long, value_name = "ID", conflicts_with = "tell", help_heading = "Conversations")]
    unmute: Option<String>,

    /// A question that waits on the user: the brief and pg steps list it until it is answered
    #[arg(long, value_name = "QUESTION", allow_hyphen_values = true, conflicts_with_all = ["rule", "decision", "error", "secret", "tell"], help_heading = "Conversations")]
    ask: Option<String>,

    /// The user's answer to a question: its number (or words only it has); the answer follows
    #[arg(long, value_name = "QUESTION", conflicts_with_all = ["rule", "decision", "error", "secret", "tell", "ask"], help_heading = "Conversations")]
    answer: Option<String>,
}

impl Args {
    pub(super) fn owner_file_operation(&self) -> bool {
        !self.file.is_empty()
            || self.path.as_ref().is_some_and(|p| {
                p.starts_with("file:") || p.split(['/', '\\']).any(|part| part.eq_ignore_ascii_case(".pg-files"))
            })
    }
    pub(super) fn run_user(self, home: &crate::project::Home) -> Result<()> {
        if self.file.len() > 1 {
            return Err(fail(USAGE, "one --file at a time in the User scope"));
        }
        super::personal::scoped_write(
            home,
            super::personal::UserWrite {
                target: self.path,
                words: self.text,
                source: self.source,
                category: self.category,
                origin: if self.guess { Some(crate::project::personal::Origin::Inferred) } else { self.origin },
                before: self.before,
                force: match (self.ask_first, self.must) {
                    (true, _) => crate::project::personal::recall::Force::Ask,
                    (_, true) => crate::project::personal::recall::Force::Stop,
                    _ => crate::project::personal::recall::Force::Say,
                },
                why: self.why,
                asked: self.asked,
                title: self.title,
                file: self.file.into_iter().next(),
            },
        )
    }

    /// What it writes, for the usage count: rule, decision, error, skill,
    /// note, tell, ask, answer, secret, file, confirm, due, table, check.
    pub fn kind(&self, project: Option<&Project>) -> &'static str {
        if self.tell.is_some() {
            "tell"
        } else if self.ask.is_some() {
            "ask"
        } else if self.answer.is_some() {
            "answer"
        } else if self.confirm.is_some() {
            "confirm"
        } else if !self.check.is_empty() {
            "check"
        } else if self.due.is_some() {
            "due"
        } else if self.description.is_some() {
            "description"
        } else if self.secret.is_some() {
            "secret"
        } else if self.rule.is_some() {
            "rule"
        } else if self.decision.is_some() {
            "decision"
        } else if self.error.is_some() {
            "error"
        } else if self.attach {
            "file"
        } else {
            match (project, self.path.as_deref()) {
                (Some(p), Some(path))
                    if crate::project::skills::is_skill(p, path.trim_start_matches(&format!("{}/", p.name))) =>
                {
                    "skill"
                }
                _ => "note",
            }
        }
    }
}

impl Args {
    fn is_record(&self) -> bool {
        self.rule.is_some() || self.decision.is_some() || self.error.is_some()
    }
    /// A key named without its value: the user is asked for it.
    pub(super) fn asks_for_a_key(&self) -> bool {
        self.secret.is_some() && self.to.is_empty() && self.path.is_none() && self.text.is_empty()
    }
}

/// Whether a note or rule of this name is here, or over a bridge ("api:n1").
fn known_here(cx: &Context, project: &Project, id: &str) -> Result<()> {
    // "api:n1" came over a bridge: looked up there, kept here
    let (from, own) = match id.split_once(':') {
        Some((name, rest)) => {
            match crate::project::bridges::heard(&cx.home, project).into_iter().find(|p| p.name == name) {
                Some(p) => (p, rest),
                None => (project.clone(), id),
            }
        }
        None => (project.clone(), id),
    };
    let index = crate::index::Index::open(&from)?;
    let known = index.note_by_ref(own)?.is_some() || index.pieces_of(Kind::Rule)?.iter().any(|p| p.id == own);
    if !known {
        return Err(fail(NOT_FOUND, format!("no note or rule {id} here (pg ls --given lists what was given)")));
    }
    Ok(())
}

fn mute(cx: &Context, id: &str, on: bool) -> Result<()> {
    let project = cx.need_project()?;
    known_here(cx, project, id)?;
    let (_, changed) = update_note(project, crate::project::plan::FILE, |n, exists, _| {
        if !exists {
            n.props.set_text("type", Kind::Project.as_str());
            n.props.set_text("title", project.name.clone());
        }
        Ok(crate::project::plan::mute(n, id, on))
    })?;
    println!(
        "ok {id}: {}",
        match (on, changed) {
            (true, true) => format!("muted, not given unasked again (pg write --unmute {id})"),
            (true, false) => "muted already".into(),
            (false, true) => "may be given again".into(),
            (false, false) => "it was not muted".into(),
        }
    );
    Ok(())
}

/// Ties a note or rule to one system, or to every one again.
fn only_on(cx: &Context, id: &str, system: &str) -> Result<()> {
    use crate::project::plan;
    let project = cx.need_project()?;
    known_here(cx, project, id)?;
    let system = plan::SYSTEMS.contains(&system).then_some(system);
    update_note(project, plan::FILE, |n, exists, _| {
        if !exists {
            n.props.set_text("type", Kind::Project.as_str());
            n.props.set_text("title", project.name.clone());
        }
        Ok(plan::tie_to_system(n, id, system))
    })?;
    match system {
        Some(s) => println!("ok {id}: given unasked on {s} only (pg write {id} --only-on any takes that back)"),
        None => println!("ok {id}: given on every system"),
    }
    Ok(())
}

pub fn run(cx: &Context, mut a: Args) -> Result<()> {
    if let Some(reference) = a.path.as_deref().filter(|s| s.starts_with("file:")) {
        if a.due.is_some() {
            return Err(fail(USAGE, "a due date belongs to a note, not to a file"));
        }
        if a.description.is_none() && a.title.is_none() {
            return Err(fail(USAGE, "say what the file is: --description \"...\" or --title \"...\""));
        }
        crate::project::assets::annotate(
            cx.need_project()?,
            reference,
            a.title.as_deref(),
            a.description.as_deref(),
            None,
        )?;
        println!("ok {reference}: described; the file is as it was");
        return Ok(());
    }
    let private = crate::project::personal::ProjectBoundary::new(&cx.home.root);
    if a.file.iter().any(|file| private.excludes(&cx.cwd.join(file))) {
        return Err(fail(USAGE, "User memory is local; use the explicit --user scope"));
    }
    one_thing(&a)?;
    // refused before anything is written
    if let Some(given) = &a.due {
        let due = crate::project::items::due_of(given).ok_or_else(|| {
            fail(USAGE, format!("give the date as 2026-12-01, +7d or +2w (none takes it off), not {given:?}"))
        })?;
        if a.path.as_deref().is_some_and(|p| p.ends_with('/')) {
            return Err(fail(USAGE, "a due date belongs to a note, not to a folder"));
        }
        a.due = Some(if due.is_empty() { "none".into() } else { due });
    }
    // words after it are the rest of what is said, or more of the same
    let rest = a.path.iter().chain(&a.text).cloned().collect::<Vec<_>>();
    if let Some(text) = &a.tell {
        return super::tell::tell(cx, &[std::slice::from_ref(text), &rest[..]].concat().join(" "));
    }
    if let Some(id) = a.mute.as_deref().or(a.unmute.as_deref()) {
        for id in std::iter::once(id).chain(rest.iter().map(String::as_str)).flat_map(|ids| ids.split(',')) {
            mute(cx, id.trim(), a.mute.is_some())?;
        }
        return Ok(());
    }
    if let Some(system) = &a.only_on {
        if rest.is_empty() {
            return Err(fail(USAGE, "say which: pg write r4 --only-on windows"));
        }
        return rest.iter().flat_map(|ids| ids.split(',')).try_for_each(|id| only_on(cx, id.trim(), system));
    }
    if let Some(q) = &a.ask {
        return super::ask::keep(cx, &[std::slice::from_ref(q), &rest[..]].concat().join(" "));
    }
    if let Some(q) = a.answer.clone() {
        // the answer is everything after the question's number
        return super::ask::answer(cx, &q, &rest.join(" "));
    }
    if let Some(id) = &a.confirm {
        return std::iter::once(id).chain(&rest).try_for_each(|id| confirm(cx, id));
    }
    if !a.check.is_empty() {
        return check(cx, &[&a.check[..], &rest[..]].concat());
    }
    // several details of a note that is there: each is kept
    let several = [a.title.is_some(), !a.asked.is_empty(), a.due.is_some() || a.description.is_some()];
    if !a.is_record()
        && a.secret.is_none()
        && a.text.is_empty()
        && a.file.is_empty()
        && several.iter().filter(|given| **given).count() > 1
        && let Some(path) = a.path.clone()
    {
        if let Some(title) = a.title.take() {
            retitle(cx, &path, &title)?;
        }
        return note_details(cx, &a, &path);
    }
    if !a.asked.is_empty() && !a.is_record() && a.text.is_empty() && a.file.is_empty() {
        return match a.path.as_deref() {
            Some(id) => asked_one(cx, id, &a.asked),
            None => asked_many(cx, &a.asked),
        };
    }
    if !(a.text.is_empty() && a.file.is_empty()) && a.secret.is_none() && !a.is_record() {
        a.path = a.path.take().map(|p| note_of_id(cx, p)).transpose()?;
    }
    if let (Some(title), Some(path)) = (&a.title, &a.path)
        && a.text.is_empty()
        && a.file.is_empty()
        && a.secret.is_none()
        && a.decision.is_none()
        && a.error.is_none()
        && !a.attach
    {
        return retitle(cx, path, title);
    }
    let items = a.secret.is_none() && (a.due.is_some() || a.description.is_some());
    if items && a.text.is_empty() && a.file.is_empty() {
        return note_items(cx, &a);
    }
    if a.file.len() > 1 || (a.file.len() == 1 && (a.attach || !is_text(&a.file[0]))) {
        for file in &a.file {
            attach(cx, &a, file)?;
        }
        // what was said with the files: in the note, after what it holds
        let mut said = given_text(&a)?;
        if !said.trim().is_empty() {
            let warning = super::mask_all([&mut said]);
            let (project, rel) = target(cx, a.path.as_deref().unwrap_or_default().trim_end_matches('/'))?;
            let project = cx.home.project(&project).ok_or_else(|| fail(NOT_FOUND, "the note is gone"))?;
            let (id, what) = write_note(&project, &rel, &said, true)?;
            println!("ok {}/{} ({id}, text {what})", project.name, rel.trim_end_matches(".md"));
            if let Some(w) = warning {
                println!("{w}");
            }
        }
        return note_details(cx, &a, a.path.as_deref().unwrap_or_default());
    }
    if let Some(title) = a.secret.clone() {
        return write_secret(cx, &title, &a);
    }
    if a.rule.is_some() || a.decision.is_some() || a.error.is_some() {
        let fields = [
            &mut a.rule,
            &mut a.decision,
            &mut a.why,
            &mut a.alternatives,
            &mut a.title,
            &mut a.error,
            &mut a.cause,
            &mut a.fix,
        ];
        let warning = super::mask_all(fields.into_iter().flatten());
        write_record(cx, &a)?;
        if let Some(w) = warning {
            println!("{w}");
        }
        return Ok(());
    }
    let Some(path) = a.path.as_deref() else {
        return Err(fail(USAGE, "say where: pg write <note> \"text\" (or --rule, --decision, --error)"));
    };
    // only words, no place
    if a.text.is_empty() && a.file.is_empty() && path.trim().contains(char::is_whitespace) {
        return plain_write(cx, path);
    }
    let mut text = text_of(&a)?;
    let warning = super::mask_all([&mut text]);
    let folder_only = path.ends_with('/');
    let (project, rel) = target(cx, path.trim_end_matches('/'))?;
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        check_name(part.trim_end_matches(".md")).map_err(|e| fail(USAGE, e.to_string()))?;
    }
    let project = match cx.home.project(&project) {
        Some(p) => p,
        None => {
            super::undo::refuse_removed(&cx.home, &project)?;
            cx.home.create_project(&project).map_err(|e| fail(USAGE, e.to_string()))?
        }
    };
    if rel.is_empty() {
        println!("ok {} (project)", project.name);
        return Ok(());
    }
    let at = Inside::new(&project, &rel).map_err(|e| fail(USAGE, e.to_string()))?;
    let new = if folder_only { at.rel.clone() } else { project.rel(&project.note_file(&at.rel)) };
    safe::check_new(&project.dir, &new).map_err(|e| fail(USAGE, e.to_string()))?;
    let rel = at.rel;
    if folder_only {
        safe::create_dir(&at.path)?;
        println!("ok {}/{rel}/ (folder)", project.name);
        return Ok(());
    }
    if text.trim().is_empty() && project.note_file(&rel).exists() {
        return Err(fail(
            USAGE,
            format!("no text given: {rel} stays as it is (pg write {path} \"text\", or pg rm {path} to take it out)"),
        ));
    }
    if !a.append && !a.replace {
        refuse_drop(&project, &rel, &text)?;
    }
    let (id, what) = write_note(&project, &rel, &text, a.append)?;
    let replaced = safe::trash::replaced(&project.note_file(&rel)).map(|r| format!(", {r}")).unwrap_or_default();
    note_details(cx, &a, &format!("{}/{}", project.name, rel.trim_end_matches(".md")))?;
    State::open(&project)?.touch_session(&cx.cwd.to_string_lossy())?;
    println!("ok {}/{} ({id}, {what}{replaced})", project.name, rel.trim_end_matches(".md"));
    // "notes/x" in shop, when a project is called notes: said aloud, so a
    // note meant for this project is not lost in the other one unseen
    if let Some(here) = &cx.project
        && here.name != project.name
    {
        println!(
            "written in project {}, not {}: {} has a project of that name; this project's own folder: pg write {}/{path} ...",
            project.name,
            here.name,
            path.split('/').next().unwrap_or(""),
            here.name
        );
    }
    if let Some(w) = warning {
        println!("{w}");
    }
    if let Some(h) = topic_hint(&project, &rel) {
        println!("{h}");
    }
    for l in super::perceive::tail(&project) {
        println!("{l}");
    }
    Ok(())
}

/// A plain write that would drop rules, or the plan's goal, steps or
/// handoffs: refused, with the command that adds to it instead.
fn refuse_drop(project: &Project, rel: &str, text: &str) -> Result<()> {
    let file = project.note_file(rel);
    let Ok(was) = crate::project::files::read_text(&file) else { return Ok(()) };
    let was = Note::parse(&was);
    let mut next = was.clone();
    // (what cannot be written at all, the write itself says)
    if crate::project::attach::write_prose(&mut next, text, false).is_err() {
        return Ok(());
    }
    let rel = project.rel(&file);
    let (mut gone, mut add) = (Vec::new(), Vec::new());
    if rel == record::RULES_FILE || was.props.text("type").is_some_and(|t| Kind::parse(t) == Kind::Rule) {
        let kept: Vec<(&str, &str)> = next.body.lines().filter_map(rule_line).collect();
        let lost: Vec<String> = was
            .body
            .lines()
            .filter_map(rule_line)
            .filter(|(id, text)| !kept.iter().any(|(i, t)| i == id || t == text))
            .map(|(id, _)| id.to_string())
            .collect();
        if !lost.is_empty() {
            gone.extend(lost);
            add.push("pg write --rule \"...\"");
        }
    } else if rel == plan::FILE {
        if !plan::goal(&was).trim().is_empty() && plan::goal(&next).trim().is_empty() {
            gone.push("the goal".to_string());
            add.push("pg open --goal \"...\"");
        }
        let kept: Vec<String> = plan::steps(&next).into_iter().map(|s| s.text).collect();
        let lost: Vec<String> = plan::steps(&was)
            .into_iter()
            .enumerate()
            .filter(|(_, s)| !s.dropped && !kept.contains(&s.text))
            .map(|(i, _)| (i + 1).to_string())
            .collect();
        if !lost.is_empty() {
            gone.push(format!("step{} {}", if lost.len() == 1 { "" } else { "s" }, lost.join(", ")));
            add.push("pg open --step \"...\"");
        }
        let kept: Vec<String> = plan::handoffs(&next).into_iter().map(|h| h.heading).collect();
        let lost = plan::handoffs(&was).iter().filter(|h| !kept.contains(&h.heading)).count();
        if lost > 0 {
            gone.push(format!("{lost} handoff{}", if lost == 1 { "" } else { "s" }));
            add.push("pg finish \"...\"");
        }
    }
    if gone.is_empty() {
        return Ok(());
    }
    Err(fail(
        USAGE,
        format!("this would drop {}. Add one: {}. Replace on purpose: --replace", gone.join(", "), add.join(", ")),
    ))
}

/// One command does one thing: what does not go together is refused by
/// name, so nothing given is left out without a word.
fn one_thing(a: &Args) -> Result<()> {
    let record = [("--rule", a.rule.is_some()), ("--decision", a.decision.is_some()), ("--error", a.error.is_some())];
    let alone = [
        ("--secret", a.secret.is_some()),
        ("--tell", a.tell.is_some()),
        ("--ask", a.ask.is_some()),
        ("--answer", a.answer.is_some()),
        ("--mute", a.mute.is_some()),
        ("--unmute", a.unmute.is_some()),
        ("--only-on", a.only_on.is_some()),
        ("--confirm", a.confirm.is_some()),
        ("--check", !a.check.is_empty()),
    ];
    let of_a_note = [
        ("--asked", !a.asked.is_empty() && !a.is_record()),
        ("--append", a.append),
        ("--replace", a.replace),
        ("--file", !a.file.is_empty()),
        ("--attach", a.attach),
        ("--due", a.due.is_some()),
        ("--description", a.description.is_some()),
    ];
    let details = [
        ("--why", a.why.is_some(), &["--decision", "--rule"][..]),
        ("--alternatives", a.alternatives.is_some(), &["--decision"]),
        ("--supersedes", a.supersedes.is_some(), &["--decision", "--rule"]),
        ("--group", a.group.is_some(), &["--rule"]),
        ("--cause", a.cause.is_some(), &["--error"]),
        ("--fix", a.fix.is_some(), &["--error"]),
        ("--files", !a.files.is_empty(), &["--error"]),
    ];
    let given = |of: &[(&'static str, bool)]| of.iter().filter(|o| o.1).map(|o| o.0).collect::<Vec<_>>();
    let mains = [given(&record), given(&alone)].concat();
    if mains.len() > 1 {
        return Err(fail(USAGE, format!("{} are things of their own: one command each", mains.join(" and "))));
    }
    let main = mains.first().copied();
    if let Some(main) = main {
        let mut stray = given(&of_a_note);
        // what a key is for is shown in the window the user pastes it into
        stray.retain(|o| !(main == "--secret" && *o == "--description" && a.asks_for_a_key()));
        stray.extend((a.from.is_some() && !given(&record).contains(&main)).then_some("--from"));
        stray.extend((a.title.is_some() && !["--decision", "--error"].contains(&main)).then_some("--title"));
        if !stray.is_empty() {
            return Err(fail(USAGE, format!("{} does not go with {main}: one command each", stray.join(", "))));
        }
    }
    for (option, given, with) in details {
        if given && !main.is_some_and(|m| with.contains(&m)) {
            let hint = if option == "--why" { " (an error has --cause; about the user: --user)" } else { "" };
            return Err(fail(USAGE, format!("{option} goes with {}{hint}", with.join(" or "))));
        }
    }
    Ok(())
}

/// A note named by its id is that note, not a new one called "n4". A record
/// is written with its own option.
fn note_of_id(cx: &Context, path: String) -> Result<String> {
    let Some(project) = &cx.project else { return Ok(path) };
    if path.contains(['/', ' ']) || project.note_file(&path).exists() {
        return Ok(path);
    }
    let Some(row) = crate::index::Index::open(project)?.note_by_ref(&path)? else { return Ok(path) };
    let own = match row.kind {
        Kind::Rule => "--rule \"...\" --supersedes",
        Kind::Decision => "--decision \"...\" --supersedes",
        Kind::Error => "--error \"<its line>\" --cause \"...\" --fix \"...\" writes",
        Kind::Project => return Err(fail(USAGE, "the project's own note: pg open --goal, pg steps, pg finish")),
        _ => return Ok(row.path.trim_end_matches(".md").to_string()),
    };
    Err(fail(
        USAGE,
        format!("{path} is a record: pg write {own} {path} (a short title: pg write {path} --title \"...\")"),
    ))
}

fn asked_one(cx: &Context, id: &str, questions: &[String]) -> Result<()> {
    let (project, row) = super::read::locate(cx, id)?;
    // a rule by its own id, a note by its id, or its path when it has none
    let known = match row.kind {
        Kind::Rule => id.rsplit(':').next().unwrap_or(id),
        _ if row.id.is_empty() => row.path.trim_end_matches(".md"),
        _ => &row.id,
    };
    match record::keep_asked(&project, known, &masked(questions))? {
        Some(true) => println!("ok {id}: comes with a message like that"),
        Some(false) => println!("ok {id}: these were kept already"),
        None => return Err(fail(NOT_FOUND, format!("{id} is not a record or a note one asks for"))),
    }
    Ok(())
}

fn masked(questions: &[String]) -> Vec<String> {
    questions.iter().map(|q| record::secrets::mask(q).0).collect()
}

/// Lines "d4 | the disk is full | builds take too much room" from stdin.
fn asked_many(cx: &Context, given: &[String]) -> Result<()> {
    if given != ["-"] {
        return Err(fail(
            USAGE,
            "say for which record: pg write d4 --asked \"...\" (or --asked - with lines \"d4 | ... | ...\")",
        ));
    }
    let project = cx.need_project()?;
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    let (mut kept, mut unknown) = (0, Vec::new());
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = line.split('|').map(str::trim);
        let id = parts.next().unwrap_or_default();
        let questions: Vec<String> = parts.filter(|q| !q.is_empty()).map(str::to_string).collect();
        match record::keep_asked(project, id, &masked(&questions))? {
            Some(_) if !questions.is_empty() => kept += 1,
            _ => unknown.push(crate::output::one_line(line, 40)),
        }
    }
    println!("ok {} found by how the user asks", crate::output::count(kept, "record"));
    if !unknown.is_empty() {
        println!("not kept (no such record, or no sentence): {}", unknown.join("; "));
    }
    Ok(())
}

/// The rest of what was given with a note: its title, source, description
/// and due date.
fn note_details(cx: &Context, a: &Args, path: &str) -> Result<()> {
    if !a.asked.is_empty() {
        asked_one(cx, path, &a.asked)?;
    }
    let said = a.from.as_deref().and_then(record::source);
    if a.title.is_some() || said.is_some() {
        let (project, row) = super::read::locate(cx, path)?;
        update_note(&project, &row.path, |n, _, _| {
            if let Some(t) = &a.title {
                n.props.set_text("title", crate::output::one_line(t.trim(), 80));
            }
            if let Some(said) = said {
                n.props.set_text("from", said);
            }
            Ok(())
        })?;
    }
    if a.description.is_some() || a.due.is_some() {
        note_items_at(cx, a, path)?;
    }
    Ok(())
}

/// `pg write "<words>"`: no place given. Kept in inbox/ until someone
/// says where it belongs.
fn plain_write(cx: &Context, words: &str) -> Result<()> {
    let project = cx.need_project()?;
    let mut text = words.trim().to_string();
    let warning = super::mask_all([&mut text]);
    State::open(project)?.touch_session(&cx.cwd.to_string_lossy())?;
    let rel = keep_in_inbox(project, &text)?;
    println!(
        "ok {}/{} (kept in inbox/: pg mv it to its folder, or write it with --rule, --decision, --error)",
        project.name,
        rel.trim_end_matches(".md")
    );
    if let Some(w) = warning {
        println!("{w}");
    }
    Ok(())
}

/// A text kept as a note in inbox/, named after its start; its path.
fn keep_in_inbox(project: &Project, text: &str) -> Result<String> {
    let slug = crate::project::names::slug(&crate::output::one_line(text, 50));
    let words: Vec<&str> = slug.split('-').filter(|w| !w.is_empty()).take(6).collect();
    let base = if words.is_empty() { "note".to_string() } else { words.join("-") };
    let mut rel = format!("inbox/{base}.md");
    let mut n = 2;
    while project.dir.join(&rel).exists() {
        rel = format!("inbox/{base}-{n}.md");
        n += 1;
    }
    write_note(project, &rel, text, false)?;
    Ok(rel)
}

/// Whether a file is text to put in a note (UTF-8, no NUL, not a document).
fn is_text(path: &std::path::Path) -> bool {
    if crate::docs::Kind::of(path).is_some() {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else { return true }; // its error comes when it is read
    // text: UTF-8 with no NUL, and hardly any control character but tabs and line ends
    std::str::from_utf8(&bytes).is_ok_and(|t| {
        let control = t.chars().filter(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r')).count();
        !t.contains('\0') && control * 100 <= t.chars().count().max(1)
    })
}

/// A file kept with a note; said what was done and whether it goes with
/// the memory to other computers.
fn attach(cx: &Context, a: &Args, file: &std::path::Path) -> Result<()> {
    use crate::project::attach::{Kept, keep, size};
    let Some(path) = a.path.as_deref() else {
        return Err(fail(USAGE, "say which note it goes with: pg write <note> --file <path>"));
    };
    if !file.is_file() {
        return Err(fail(NOT_FOUND, format!("no file {}", file.display())));
    }
    let (project, rel) = target(cx, path.trim_end_matches('/'))?;
    let project = match cx.home.project(&project) {
        Some(p) => p,
        None => cx.home.create_project(&project).map_err(|e| fail(USAGE, e.to_string()))?,
    };
    if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
        for reference in crate::project::assets::import_many(&project, &rel, &[file.to_path_buf()], true)? {
            println!("ok {reference}: Markdown original kept as an inert file, not a project note");
        }
        return Ok(());
    }
    let kept = keep(&project, &rel, file).map_err(|e| fail(USAGE, e.to_string()))?;
    let note = rel.trim_end_matches(".md");
    // its reference: how to read it again and say what it is
    let reference = |name: &str| {
        crate::project::assets::reference_of(&project, &rel, name).map_or(String::new(), |r| format!("; {r}"))
    };
    let bytes = match &kept {
        Kept::New { name, size: s } => {
            println!("ok {}/{note}: {name} kept with it ({}){}", project.name, size(*s), reference(name));
            *s
        }
        Kept::Version { name, size: s, old } => {
            println!(
                "ok {}/{note}: {name} changed, kept as the new version ({}); the old one is {old}{}",
                project.name,
                size(*s),
                reference(name)
            );
            *s
        }
        Kept::Same { name } => {
            println!(
                "ok {}/{note}: {name} is kept already, the same (nothing copied){}",
                project.name,
                reference(name)
            );
            return Ok(());
        }
    };
    State::open(&project)?.touch_session(&cx.cwd.to_string_lossy())?;
    State::open(&project)?.record(crate::state::journal::Did::Write {
        kind: "attach".into(),
        id: String::new(),
        what: format!("{note} {}", file.display()),
    })?;
    // whether it goes with the memory to the other computers
    match crate::sync::Config::load(&cx.home) {
        None => {}
        Some(c) if !c.attachments => {
            println!("attachments are not synced: it stays on this computer (pg sync files on turns them on)")
        }
        Some(c) if bytes > c.attach_mb * 1024 * 1024 => println!(
            "it stays on this computer: {} is over the sync limit of {} MB (pg sync files --limit changes it)",
            size(bytes),
            c.attach_mb
        ),
        Some(_) => println!("it goes with the memory to your other computers at the next sync"),
    }
    Ok(())
}

/// A to-do ticked off, by "<note id>.<number>".
fn check(cx: &Context, done: &[String]) -> Result<()> {
    for which in done {
        let (id, n) =
            which.trim().rsplit_once('.').and_then(|(id, n)| Some((id, n.parse::<usize>().ok()?))).ok_or_else(
                || {
                    fail(
                        USAGE,
                        format!("give the to-do as pg ls --todo shows it: <note id>.<number> (n4.2), not {which:?}"),
                    )
                },
            )?;
        let (project, row) = super::read::locate(cx, id)?;
        let (_, text) = update_note(&project, &row.path, |note, _, _| {
            Ok(crate::project::items::set_todo(&mut note.body, n, true))
        })?;
        match text {
            Some(t) => println!("ok {id}.{n} done: {t}"),
            None => {
                return Err(fail(
                    NOT_FOUND,
                    format!("{id} has no to-do {n} (pg ls --todo lists them with their numbers)"),
                ));
            }
        }
    }
    Ok(())
}

/// A record or note called something else; its id, path and text stay.
fn retitle(cx: &Context, id: &str, title: &str) -> Result<()> {
    let title = crate::output::one_line(title.trim(), 80);
    if title.is_empty() {
        return Err(fail(USAGE, "give the title: pg write d5 --title \"Refund window\""));
    }
    if crate::record::secrets::mask(&title).0 != title {
        return Err(fail(USAGE, "a title is shown everywhere: no key in it"));
    }
    let (project, row) = super::read::locate(cx, id)?;
    if row.kind == Kind::Project {
        return Err(fail(USAGE, "a project is renamed with pg mv"));
    }
    update_note(&project, &row.path, |n, _, _| {
        n.props.set_text("title", title.clone());
        Ok(())
    })?;
    println!("ok {id} is now called: {title}");
    Ok(())
}

/// What a note is about, in its properties; empty takes it off.
fn describe(project: &Project, rel: &str, given: &str) -> Result<()> {
    let mut text = crate::output::one_line(given, 900);
    if text.ends_with("...") && !given.trim_end().ends_with("...")
        || text.ends_with('…') && !given.trim_end().ends_with('…')
    {
        println!("the description is cut at 900 characters: more of it belongs in the note");
    }
    super::mask_all([&mut text]);
    update_note(project, rel, |n, _, _| {
        if text.is_empty() {
            n.props.remove("description");
        } else {
            n.props.set_text("description", text.clone());
        }
        Ok(())
    })?;
    Ok(())
}

/// A note's description or due date changed: the note must be there.
fn note_items(cx: &Context, a: &Args) -> Result<()> {
    let Some(path) = a.path.as_deref() else {
        return Err(fail(USAGE, "say which note: pg write <note> --due 2026-12-01 or --description \"...\""));
    };
    note_details(cx, a, path)
}

fn note_items_at(cx: &Context, a: &Args, path: &str) -> Result<()> {
    use crate::project::items;
    let (project, row) = super::read::locate(cx, path)?;
    let shown = row.path.trim_end_matches(".md").to_string();
    if let Some(d) = &a.description {
        describe(&project, &row.path, d)?;
        println!("ok {shown} {}", if d.trim().is_empty() { "has no description now" } else { "described" });
    }
    if let Some(given) = &a.due {
        let due = items::due_of(given).ok_or_else(|| {
            fail(USAGE, format!("give the date as 2026-12-01, +7d or +2w (none takes it off), not {given:?}"))
        })?;
        update_note(&project, &row.path, |n, _, _| {
            if due.is_empty() {
                n.props.remove("due");
            } else {
                n.props.set_text("due", due.clone());
            }
            Ok(())
        })?;
        match items::days_left(&due) {
            Some(d) => println!("ok {shown} is due {due} ({})", items::when(d)),
            None => println!("ok {shown} has no due date now"),
        }
    }
    Ok(())
}

/// A folder is a category of notes: its first note says so, so that the
/// next topic of it goes in a note of its own.
pub fn topic_hint(project: &crate::project::Project, rel: &str) -> Option<String> {
    let rel = if rel.ends_with(".md") { rel.to_string() } else { format!("{rel}.md") };
    let text = std::fs::read_to_string(project.dir.join(&rel)).ok()?;
    if !plain_note(&text) {
        return None;
    }
    let (folder, _) = rel.rsplit_once('/')?;
    let notes = std::fs::read_dir(project.dir.join(folder))
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".md"))
        .count();
    (notes == 1).then(|| {
        // said as a note for the next write: an agent reading only the last
        // line took it for "not written" and wrote the note twice
        format!("written; {folder}/ is a category: the next topic of it goes in its own note there (pg write {folder}/<topic> \"...\")")
    })
}

/// A note people write freely: not the project note, rules, a decision or
/// an error (those have their own sections).
pub fn plain_note(text: &str) -> bool {
    let note = crate::note::Note::parse(text);
    !matches!(note.props.text("type"), Some("project" | "rule" | "rules" | "decision" | "error"))
}

/// A secret to the project's env file, by its title.
fn write_secret(cx: &Context, title: &str, a: &Args) -> Result<()> {
    let project = cx.need_project()?;
    if !a.to.is_empty() {
        if a.path.is_some() || !a.text.is_empty() {
            return Err(fail(USAGE, "--to takes a key this project has; it goes without a value"));
        }
        return copy_secret(cx, project, title, &a.to);
    }
    let given: Vec<String> = a.path.iter().chain(a.text.iter()).cloned().collect();
    let value = if given.len() == 1 && given[0] == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s.trim_end_matches(['\r', '\n']).to_string()
    } else {
        given.join(" ")
    };
    // no value given: the user pastes it into a window, unseen by the agent
    if a.asks_for_a_key() && !title.trim().is_empty() {
        return super::key_window::ask(cx, title, a.description.as_deref().unwrap_or(""));
    }
    if title.trim().is_empty() || value.trim().is_empty() {
        return Err(fail(USAGE, "a secret needs a title: pg write --secret \"Npm Api\" opens a window for its value"));
    }
    let (s, new, file) = crate::project::env::keep(project, &cx.code_dirs(project), title, value.trim())?;
    State::open(project)?.record(crate::state::journal::Did::Secret { title: s.title.clone(), new })?;
    println!(
        "ok {} {} in {}: use ${} in pg run (pg run -- <command with ${}>)",
        s.show(),
        if new { "kept" } else { "replaced" },
        file.file_name().map(|f| f.to_string_lossy()).unwrap_or_default(),
        s.name,
        s.name
    );
    Ok(())
}

/// Puts a key of this project into others' env files, unseen. One that has
/// another key of that name keeps its own.
fn copy_secret(cx: &Context, project: &Project, title: &str, to: &[String]) -> Result<()> {
    use crate::project::env;
    let is = |s: &env::Secret| s.title.eq_ignore_ascii_case(title.trim()) || s.name.eq_ignore_ascii_case(title.trim());
    let key = env::load(project).into_iter().find(is).ok_or_else(|| {
        fail(
            NOT_FOUND,
            format!("{} keeps no key {title:?}: pg write --secret \"{title}\" asks the user for it", project.name),
        )
    })?;
    // every name is known before anything is written
    let others = to
        .iter()
        .map(|name| cx.home.project(name.trim()).ok_or_else(|| fail(NOT_FOUND, format!("no project {name:?} (pg ls)"))))
        .collect::<Result<Vec<_>>>()?;
    for other in others.iter().filter(|o| o.name != project.name) {
        match env::load(other).into_iter().find(is) {
            Some(has) if has.value == key.value => println!("ok {}: has it already", other.name),
            Some(has) => println!("{}: has another {}, which stays", other.name, has.name),
            None => {
                let (s, new) = env::set(other, &key.title, &key.value)?;
                State::open(other)?.record(crate::state::journal::Did::Secret { title: s.title.clone(), new })?;
                println!("ok {}: {} kept in its env file", other.name, s.name);
            }
        }
    }
    Ok(())
}

/// A rule, a decision or an error, put in its place by record/.
fn write_record(cx: &Context, a: &Args) -> Result<()> {
    if a.path.is_some() || !a.text.is_empty() {
        return Err(fail(
            USAGE,
            "a rule, decision or error goes to its own place: give its text to --rule, --decision or --error",
        ));
    }
    let project = cx.need_project()?;
    let usage = |e: anyhow::Error| fail(USAGE, e.to_string());
    if a.supersedes.is_some() && a.rule.is_none() && a.decision.is_none() {
        return Err(fail(USAGE, "--supersedes goes with --decision or --rule: the one that replaces it"));
    }
    let (kind, w): (&str, Written) = if let Some(text) = &a.rule {
        // a rule is one line: its reason stands at the end of it
        let text = match a.why.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
            Some(why) => format!("{} (why: {why})", text.trim()),
            None => text.clone(),
        };
        let text = record::rule_from(&text, a.from.as_deref());
        match &a.supersedes {
            Some(old) => (
                "rule",
                record::rule_replacing(project, &text, a.group.as_deref(), old)
                    .map_err(|e| fail(NOT_FOUND, e.to_string()))?,
            ),
            None => ("rule", record::rule(project, &text, a.group.as_deref())?),
        }
    } else if let Some(text) = &a.decision {
        if !a.as_said && crate::search::bearing::as_typed(text) {
            return Err(fail(
                USAGE,
                "not kept yet: this reads like what somebody typed. Say what was decided in one plain sentence, as a statement with a full stop, in the user's language; it is found much better then. To keep these very words: --as-said",
            ));
        }
        let d = DecisionInput {
            text,
            title: a.title.as_deref(),
            why: a.why.as_deref(),
            alternatives: a.alternatives.as_deref(),
            supersedes: a.supersedes.as_deref(),
            commit: crate::code::head_commit(&cx.home, project),
        };
        ("decision", record::decision(project, &d).map_err(usage)?)
    } else {
        let line = a.error.as_deref().unwrap_or_default();
        let (files, symbols) =
            if a.files.is_empty() { code_of(cx, project, line)? } else { (a.files.clone(), Vec::new()) };
        let commit = crate::code::head_commit(&cx.home, project);
        let code_state = match crate::code::notes::open(&cx.home, project)? {
            Some(code) => crate::code::stale::state_of(&code, &files, &symbols)?,
            None => None,
        };
        let e = ErrorInput {
            line,
            cause: a.cause.as_deref(),
            fix: a.fix.as_deref(),
            files,
            symbols,
            commit,
            code_state,
            draft: false,
        };
        ("error", record::error(project, &e).map_err(usage)?)
    };
    // where a decision's or an error's text came from, on the record
    if kind != "rule"
        && let Some(said) = a.from.as_deref().and_then(record::source)
        && let Some(row) = crate::index::Index::open(project)?.note_by_ref(&w.id)?
    {
        crate::index::update_note(project, &row.path, |n, _, _| {
            n.props.set_text("from", said);
            Ok(())
        })?;
    }
    // a record written again keeps its own title, unless one is given
    if kind != "rule"
        && let Some(title) = a.title.as_deref().map(|t| crate::output::one_line(t.trim(), 80)).filter(|t| !t.is_empty())
        && let Some(row) = crate::index::Index::open(project)?.note_by_ref(&w.id)?
    {
        crate::index::update_note(project, &row.path, |n, _, _| {
            n.props.set_text("title", title);
            Ok(())
        })?;
    }
    if !a.asked.is_empty() {
        record::keep_asked(project, &w.id, &masked(&a.asked))?;
    }
    let state = State::open(project)?;
    state.record(crate::state::journal::Did::Write {
        kind: kind.to_string(),
        id: w.id.clone(),
        what: w.what.clone(),
    })?;
    state.touch_session(&cx.cwd.to_string_lossy())?;
    // a record written again takes the place of its old reason or fix
    let replaced = match crate::index::Index::open(project)?.note_by_ref(&w.id)? {
        Some(row) if kind != "rule" => safe::trash::replaced(&project.note_file(&row.path)),
        _ => None,
    };
    let replaced = replaced.map(|r| format!(", {r}")).unwrap_or_default();
    println!("ok {} ({kind} {}{replaced})", w.id, w.what);
    for n in &w.notes {
        println!("{n}");
    }
    if a.asked.is_empty() && w.what == "created" {
        println!(
            "how would the user bring it up? Two short sentences in their words and language make it come with their message: pg write {} --asked \"...\" --asked \"...\"",
            w.id
        );
    }
    if let Some(rule) = &a.rule
        && let Some((id, text)) = record::rule_elsewhere(&cx.home, project, rule)
    {
        println!(
            "{id} says much the same ({text}). If the user wants it in every project: pg write --user \"...\", then pg rm the rules"
        );
    }
    if a.decision.as_ref().is_some_and(|d| d.chars().count() > record::current::LONG) {
        println!("long for a decision: one sentence with what was decided is found better; the reason goes in --why");
    }
    // new records only: an updated one has its title already
    if w.what == "created" && a.title.is_none() && a.decision.as_deref().is_some_and(record::title_is_cut) {
        println!(
            "its title is the start of a long sentence; a short one tells it apart: pg write {} --title \"...\"",
            w.id
        );
    }
    for l in super::perceive::tail(project) {
        println!("{l}");
    }
    Ok(())
}

/// The files and functions of the project's code an error line points at
/// (file:line), for an error written without --files.
fn code_of(cx: &Context, project: &Project, line: &str) -> Result<(Vec<String>, Vec<String>)> {
    let (mut files, mut symbols) = (Vec::new(), Vec::new());
    let places = crate::testrun::parse::locations(line);
    if places.is_empty() {
        return Ok((files, symbols));
    }
    let Some(code) = crate::code::notes::open(&cx.home, project)? else { return Ok((files, symbols)) };
    for (file, n) in places {
        if let Some((folder, path)) = code.locate(&file)? {
            if let Some(s) = code.at(&folder, &path, n)? {
                symbols.push(s.qualified);
            }
            files.push(code.display(&folder, &path));
        }
    }
    Ok((files, symbols))
}

/// Writes a plain note (replacing its body, or appending to it).
pub fn write_note(project: &Project, rel: &str, text: &str, append: bool) -> Result<(String, &'static str)> {
    let (id, what) = update_note(project, rel, |n, exists, _| {
        if !exists {
            let title = rel.trim_end_matches(".md").rsplit('/').next().unwrap_or(rel).to_string();
            n.props.set_text("type", Kind::Note.as_str());
            n.props.set_text("title", title);
            crate::project::attach::write_prose(n, text, false)?;
            return Ok("created");
        }
        crate::project::attach::write_prose(n, text, append)?;
        Ok(if append { "appended" } else { "updated" })
    })?;
    State::open(project)?.record(crate::state::journal::Did::Write {
        kind: project.rel(&project.note_file(rel)),
        id: id.clone(),
        what: what.to_string(),
    })?;
    Ok((id, what))
}

/// A record said to be still right after its code changed: it keeps the
/// code as it is now (the hashes and the commit), so it is not marked again
/// until that code changes again.
/// Something pg asked about (pg ls --review) that still holds: not asked
/// again while it reads the same.
fn keep(cx: &Context, id: &str) -> Result<bool> {
    use crate::record::current;
    let id = id.replace(' ', "");
    let of_the_plan = id == "goal" || id.starts_with("step:");
    let of_decisions = id.contains(',');
    // a rule or a decision is confirmed below when it was not asked about
    let a_decision = !of_decisions && id.starts_with('d');
    if !of_the_plan && !of_decisions && !a_decision && !id.starts_with('r') {
        return Ok(false);
    }
    let project = cx.need_project()?;
    let index = crate::index::Index::open(project)?;
    let state = State::open(project)?;
    let asked = if of_decisions {
        current::one_subject(&index, &state)?
    } else if a_decision {
        current::planned(&index, &state, &cx.code_dirs(project))?
    } else {
        let note = crate::project::files::read_text(&project.note_file(crate::project::plan::FILE))
            .map(|t| crate::note::Note::parse(&t))
            .unwrap_or_default();
        current::left_behind(&index, &state, &note, &cx.code_dirs(project))?
    };
    let Some(item) = asked.iter().find(|i| i.id == id) else {
        if of_the_plan || of_decisions {
            println!("nothing asked about {id} (pg ls --review)");
        }
        return Ok(of_the_plan || of_decisions);
    };
    current::keep(&state, item)?;
    state.record(crate::state::journal::Did::Write {
        kind: "confirm".into(),
        id: id.clone(),
        what: "still right".into(),
    })?;
    println!("ok {id}: still right, not asked again while it reads the same");
    Ok(true)
}

fn confirm(cx: &Context, id: &str) -> Result<()> {
    if id.starts_with('p') && id[1..].parse::<u64>().is_ok() {
        return super::personal::confirm(&cx.home, id);
    }
    if keep(cx, id)? {
        return Ok(());
    }
    if let Some(project) = &cx.project
        && crate::record::back_in_force(project, id)?
    {
        println!("ok {id}: in force again");
        return Ok(());
    }
    let (project, row) = super::read::locate(cx, id)?;
    // a draft rule pg wrote: confirmed, it is a rule (out of the drafts)
    if row.path == crate::record::RULES_FILE {
        let (_, moved) = update_note(&project, &row.path, |n, _, _| {
            let mut text = None;
            let lines: Vec<String> = n
                .body
                .lines()
                .filter(|l| match crate::note::rule_line(l) {
                    Some((rid, t)) if rid == id && t.starts_with("(draft)") => {
                        text = Some(t.trim_start_matches("(draft)").trim().to_string());
                        false
                    }
                    _ => true,
                })
                .map(str::to_string)
                .collect();
            let Some(text) = text else { return Ok(false) };
            n.body = lines.join("\n");
            if n.section(super::act::DRAFT_RULES).is_some_and(|s| s.trim().is_empty()) {
                n.remove_section(super::act::DRAFT_RULES);
            }
            let section = n.section("General").unwrap_or_default();
            let line = format!("- {id}: {text}");
            n.set_section("General", &if section.trim().is_empty() { line } else { format!("{section}\n{line}") });
            Ok(true)
        })?;
        if moved {
            State::open(&project)?.record(crate::state::journal::Did::Write {
                kind: "confirm".into(),
                id: id.to_string(),
                what: "confirmed the draft rule".into(),
            })?;
            println!("ok {id} (a rule now; reword it: pg write --rule \"...\" and pg rm {id})");
            return Ok(());
        }
    }
    // a draft pg wrote: confirming keeps it as a record
    let path = project.dir.join(&row.path);
    let status =
        crate::note::Note::parse(&crate::project::files::read_text(&path)?).props.text("status").map(str::to_string);
    // archived for being unused: in use again
    if status.as_deref() == Some("archived") {
        update_note(&project, &row.path, |n, _, _| {
            n.props.set_text("status", "active");
            n.props.set_text("last_seen", crate::output::date(crate::output::now()));
            Ok(())
        })?;
        State::open(&project)?.record(crate::state::journal::Did::Write {
            kind: "confirm".into(),
            id: id.to_string(),
            what: "back in use".into(),
        })?;
        println!("ok {id} (back in use: no longer archived)");
        return Ok(());
    }
    if status.as_deref() == Some("draft") {
        update_note(&project, &row.path, |n, _, _| {
            n.props.set_text("status", "active");
            Ok(())
        })?;
        State::open(&project)?.record(crate::state::journal::Did::Write {
            kind: "confirm".into(),
            id: id.to_string(),
            what: "confirmed the draft".into(),
        })?;
        println!("ok {id} (the draft is a record now; its cause: pg write --error \"<its line>\" --cause \"...\")");
        return Ok(());
    }
    let Some(code) = crate::code::notes::open(&cx.home, &project)? else {
        return Err(fail(USAGE, "no code folder is linked to this project: nothing to compare the record with"));
    };
    let note = crate::note::Note::parse(&crate::project::files::read_text(&project.dir.join(&row.path))?);
    let props = crate::index::Index::open(&project)?.props_at(&row.path);
    let drift = crate::code::stale::Staleness::new(&cx.home, &project).drift(&props)?.unwrap_or_default();
    if !drift.gone.is_empty() {
        return Err(fail(
            USAGE,
            format!(
                "{} {} gone: change the record (pg write) or take it out (pg rm {id}); confirming keeps nothing",
                drift.gone.join(", "),
                if drift.gone.len() == 1 { "is" } else { "are" }
            ),
        ));
    }
    // the places it names: its code_state's, else its files and symbols
    let mut files = note.props.list("files");
    let mut symbols = note.props.list("symbols");
    if let Some(state) = note.props.text("code_state") {
        for e in state.split(',') {
            let place = e.trim().rsplit_once('=').map(|(p, _)| p).unwrap_or("");
            match place.split_once('#') {
                Some((f, s)) => {
                    files.push(f.to_string());
                    symbols.push(s.to_string());
                }
                None if !place.is_empty() => files.push(place.to_string()),
                None => {}
            }
        }
    }
    let state = crate::code::stale::state_of(&code, &files, &symbols)?;
    let commit = crate::code::head_commit(&cx.home, &project);
    update_note(&project, &row.path, |n, _, _| {
        if let Some(s) = &state {
            n.props.set_text("code_state", s.clone());
        }
        if let Some(c) = &commit {
            n.props.set_text("commit", c.clone());
        }
        Ok(())
    })?;
    State::open(&project)?.record(crate::state::journal::Did::Write {
        kind: "confirm".into(),
        id: id.to_string(),
        what: "confirmed".into(),
    })?;
    println!("ok {id} (confirmed: it keeps the code as it is now)");
    Ok(())
}

/// The project and the path in it a write is aimed at.
fn target(cx: &Context, path: &str) -> Result<(String, String)> {
    let path = path.trim_start_matches('/');
    if path.is_empty() {
        return Err(fail(USAGE, "say where: pg write <note> \"text\" (or folder/, or project/)"));
    }
    let (first, rest) = path.split_once('/').unwrap_or((path, ""));
    match &cx.project {
        // inside the current project, unless the path names another project
        // and this one has no folder of that name
        Some(p)
            if first != p.name
                && !rest.is_empty()
                && cx.home.project(first).is_some()
                && !p.dir.join(first).is_dir() =>
        {
            Ok((first.to_string(), rest.to_string()))
        }
        Some(p) if first == p.name && !rest.is_empty() => Ok((p.name.clone(), rest.to_string())),
        Some(p) => Ok((p.name.clone(), path.to_string())),
        // no current project: the first part is the project
        None => {
            check_name(first).map_err(|e| fail(USAGE, e.to_string()))?;
            Ok((first.to_string(), rest.to_string()))
        }
    }
}

/// The text of a note: what was given, then the text of the file.
fn text_of(a: &Args) -> Result<String> {
    let said = given_text(a)?;
    let Some(f) = a.file.first() else { return Ok(said) };
    let file = std::fs::read_to_string(f)?;
    Ok(if said.trim().is_empty() { file } else { format!("{}\n\n{file}", said.trim_end()) })
}

fn given_text(a: &Args) -> Result<String> {
    if a.text.len() == 1 && a.text[0] == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(s);
    }
    Ok(a.text.join(" "))
}
