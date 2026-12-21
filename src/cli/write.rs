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
use crate::note::Kind;
use crate::project::{Project, check_name};
use crate::record::{self, DecisionInput, ErrorInput, Written};
use crate::state::State;
use anyhow::{Context as _, Result};
use std::io::Read;

#[derive(clap::Args)]
#[command(after_help = "Examples:
  pg write setup/dev-server \"Run npm start\"      # replace the note body
  pg write setup/dev-server --append \"Port 3000\"
  pg write --rule \"Tests run with --release\" --group Tests
  pg write --decision \"Use Postgres\" --why \"Several writers\"
  pg write --error \"catalog checksum mismatch\" --cause \"CRLF\" --fix \"Normalize to LF\"
  pg write --secret \"Build key\" -                # read from stdin
  pg write --tell \"I am changing refund.go\"
  pg write --ask \"Which address goes on invoices?\"
  pg write --answer 2 \"The registered office\"")]
pub struct Args {
    /// Write or edit a local User note instead of a project note
    #[arg(long, conflicts_with_all = ["append","attach","secret","rule","group","decision","why","alternatives","supersedes","from","error","cause","fix","files","confirm","due","table","under","check","uncheck","tell","ask","answer","answers"])]
    pub(super) user: bool,
    /// Brief source for a User note, not a transcript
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

    /// Import text. Project notes can attach binaries; User accepts only explicit Markdown/text.
    #[arg(long, value_name = "FILE", help_heading = "Notes and files")]
    file: Option<std::path::PathBuf>,

    /// Keep the original file with the note, even for text
    #[arg(long, requires = "file", help_heading = "Notes and files")]
    attach: bool,

    /// Save the next value in the project's env file. Use "-" to read from stdin
    #[arg(long, value_name = "TITLE", conflicts_with_all = ["rule", "decision", "error"], help_heading = "Project secrets")]
    secret: Option<String>,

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

    /// Why it was decided
    #[arg(long, requires = "decision", allow_hyphen_values = true, help_heading = "Rules and decisions")]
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

    /// Inspect multiple original files for one project note; nothing changes without --apply-files
    #[arg(long,num_args=1..,value_name="PATH",conflicts_with_all=["user","file","rule","decision","error","secret","append","replace_text","excerpt","forget_excerpts"])]
    import_files: Vec<std::path::PathBuf>,
    /// Verify an earlier preview receipt when committing a file batch
    #[arg(long, requires = "apply_files")]
    expect_files: Option<String>,
    /// Commit the preflighted originals to the selected note
    #[arg(long, requires = "import_files")]
    apply_files: bool,
    /// Replace editable UTF-8 content with stdin (-), retaining the pinned prior revision
    #[arg(long,value_parser=["-"],conflicts_with_all=["user","file","append","excerpt","forget_excerpts","description","file_tags","title"])]
    replace_text: Option<String>,
    /// Explicitly accept a selected local excerpt into this project's file search
    #[arg(long, value_name="SELECTOR",conflicts_with_all=["user","file","append","forget_excerpts","title","description","file_tags"])]
    excerpt: Option<String>,
    /// Supply a human caption for the selected anchor instead of extracting its contents
    #[arg(long, requires = "excerpt")]
    caption: Option<String>,
    /// Remove this file's local derived search excerpts, without changing originals
    #[arg(long,conflicts_with_all=["user","file","append","title","description","file_tags"])]
    forget_excerpts: bool,
    /// A description for the file handle named as the target
    #[arg(long, conflicts_with_all=["user","file","rule","decision","error","secret","append"])]
    description: Option<String>,
    /// Replace tags on the selected managed file
    #[arg(long, value_delimiter=',', conflicts_with_all=["user","file","rule","decision","error","secret","append"])]
    file_tags: Option<Vec<String>>,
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

    /// Edit a table with add "a | b | c", sort <column> (- for descending) or sum <column>
    #[arg(long, num_args = 1.., value_name = "ACTION", allow_hyphen_values = true, help_heading = "Notes and files")]
    table: Vec<String>,

    /// With --table: the table under this heading (default: the note's first)
    #[arg(long, value_name = "HEADING", requires = "table", help_heading = "Notes and files")]
    under: Option<String>,

    /// Tick off a to-do: <note id>.<number> as pg ls --todo gives it (n4.2); several with commas
    #[arg(long, value_name = "TODO", value_delimiter = ',', conflicts_with_all = ["rule", "decision", "error", "secret"], help_heading = "Notes and files")]
    check: Vec<String>,

    /// Open a ticked to-do again: <note id>.<number>
    #[arg(long, value_name = "TODO", value_delimiter = ',', help_heading = "Notes and files")]
    uncheck: Vec<String>,

    /// Tell other conversations here once, at their next pg command within a day
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true, conflicts_with_all = ["rule", "decision", "error", "secret"], help_heading = "Conversations")]
    tell: Option<String>,

    /// A question that waits on the user: the brief and pg steps list it until it is answered
    #[arg(long, value_name = "QUESTION", allow_hyphen_values = true, conflicts_with_all = ["rule", "decision", "error", "secret", "tell"], help_heading = "Conversations")]
    ask: Option<String>,

    /// The user's answer to a question: its number (or words only it has); the answer follows
    #[arg(long, value_name = "QUESTION", conflicts_with_all = ["rule", "decision", "error", "secret", "tell", "ask"], help_heading = "Conversations")]
    answer: Option<String>,

    /// Many answers at once, as JSON (or a file of it, - for stdin): [{"question": "2", "answer": "..."}] or {"2": "..."}
    #[arg(long, value_name = "JSON", conflicts_with_all = ["rule", "decision", "error", "secret", "tell", "ask", "answer"], help_heading = "Conversations")]
    answers: Option<String>,
}

impl Args {
    pub(super) fn owner_file_operation(&self) -> bool {
        self.file.is_some()
            || !self.import_files.is_empty()
            || self.path.as_ref().is_some_and(|p| {
                p.starts_with("file:") || p.split(['/', '\\']).any(|part| part.eq_ignore_ascii_case(".pg-files"))
            })
    }
    pub(super) fn run_user(self, home: &crate::project::Home) -> Result<()> {
        super::personal::scoped_write(
            home,
            super::personal::UserWrite {
                target: self.path,
                words: self.text,
                source: self.source,
                category: self.category,
                origin: self.origin,
                title: self.title,
                file: self.file,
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
        } else if self.answer.is_some() || self.answers.is_some() {
            "answer"
        } else if self.confirm.is_some() {
            "confirm"
        } else if !self.check.is_empty() || !self.uncheck.is_empty() {
            "check"
        } else if self.due.is_some() {
            "due"
        } else if !self.table.is_empty() {
            "table"
        } else if self.secret.is_some() {
            "secret"
        } else if self.rule.is_some() {
            "rule"
        } else if self.decision.is_some() {
            "decision"
        } else if self.error.is_some() {
            "error"
        } else if self.file.is_some() && self.attach {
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

pub fn run(cx: &Context, mut a: Args) -> Result<()> {
    if !a.import_files.is_empty() {
        anyhow::ensure!(a.text.is_empty(), "give one owner note followed by --import-files paths");
        let path = a.path.as_deref().context("choose an owner note for the selected files")?;
        let project = cx.need_project()?;
        let (owner, rel) = target(cx, path)?;
        anyhow::ensure!(owner == project.name, "select the intended project explicitly");
        let rows = if !a.apply_files {
            let (ticket, rows) = crate::project::assets::preview_import(project, &rel, &a.import_files)?;
            println!("Preview only. Add --apply-files --expect-files {ticket} to keep precisely this selection.");
            rows
        } else if let Some(ticket) = a.expect_files.as_deref() {
            crate::project::assets::apply_import(project, &rel, &a.import_files, ticket)?
        } else {
            crate::project::assets::import_many(project, &rel, &a.import_files, true)?
        };
        for line in rows {
            println!("{line}");
        }
        return Ok(());
    }
    if let Some(reference) = a.path.as_deref().filter(|s| s.starts_with("file:")) {
        if a.replace_text.is_some() {
            let mut body = String::new();
            std::io::stdin().take(1024 * 1024 + 1).read_to_string(&mut body)?;
            crate::project::assets::revise_text(cx.need_project()?, reference, &body)?;
            println!("ok: text revision saved; previous evidence retained");
            return Ok(());
        }
        if let Some(sel) = &a.excerpt {
            crate::project::assets::remember(cx.need_project()?, reference, sel, a.caption.as_deref())?;
            println!("ok: local excerpt saved; no upload");
            return Ok(());
        }
        if a.forget_excerpts {
            crate::project::assets::forget(cx.need_project()?, reference)?;
            println!("ok: local excerpts removed; original unchanged");
            return Ok(());
        }
        anyhow::ensure!(
            a.text.is_empty()
                && a.file.is_none()
                && !a.user
                && !a.append
                && a.rule.is_none()
                && a.decision.is_none()
                && a.error.is_none()
                && a.secret.is_none()
                && a.tell.is_none()
                && a.ask.is_none()
                && a.answer.is_none()
                && a.answers.is_none()
                && a.confirm.is_none(),
            "use --title, --description or --file-tags for a file reference"
        );
        crate::project::assets::annotate(
            cx.need_project()?,
            reference,
            a.title.as_deref(),
            a.description.as_deref(),
            a.file_tags.as_deref(),
        )?;
        println!("ok {reference}: metadata saved; original unchanged");
        return Ok(());
    }
    anyhow::ensure!(
        a.description.is_none()
            && a.file_tags.is_none()
            && a.replace_text.is_none()
            && a.excerpt.is_none()
            && !a.forget_excerpts,
        "file operations require a file:<note>:<id> target"
    );
    if let Some(file) = &a.file
        && crate::project::personal::ProjectBoundary::new(&cx.home.root).excludes(&cx.cwd.join(file))
    {
        return Err(fail(USAGE, "User memory is local; use the explicit --user scope"));
    }
    if let Some(text) = a.tell.clone() {
        return super::tell::tell(cx, &text);
    }
    if let Some(q) = a.ask.clone() {
        return super::ask::keep(cx, &q);
    }
    if let Some(json) = &a.answers {
        return super::ask::answer_many(cx.need_project()?, json);
    }
    if let Some(q) = a.answer.clone() {
        // the answer is everything after the question's number
        let words: Vec<String> = a.path.iter().cloned().chain(a.text.iter().cloned()).collect();
        return super::ask::answer(cx, &q, &words.join(" "), a.why.as_deref());
    }
    if let Some(id) = a.confirm.clone() {
        return confirm(cx, &id);
    }
    if !a.check.is_empty() || !a.uncheck.is_empty() {
        return check(cx, &a.check, &a.uncheck);
    }
    if a.due.is_some() || !a.table.is_empty() {
        return note_items(cx, &a);
    }
    if let Some(f) = &a.file
        && (a.attach || !is_text(f))
    {
        return attach(cx, &a, f);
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
    // only words, no place: the autonomous mode sorts it (kind, folder)
    if a.text.is_empty() && a.file.is_none() && path.trim().contains(char::is_whitespace) {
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
        None => cx.home.create_project(&project).map_err(|e| fail(USAGE, e.to_string()))?,
    };
    if rel.is_empty() {
        println!("ok {} (project)", project.name);
        return Ok(());
    }
    if folder_only {
        std::fs::create_dir_all(project.dir.join(&rel))?;
        println!("ok {}/{rel}/ (folder)", project.name);
        return Ok(());
    }
    if text.trim().is_empty() && project.note_file(&rel).exists() {
        return Err(fail(
            USAGE,
            format!("no text given: {rel} stays as it is (pg write {path} \"text\", or pg rm {path} to take it out)"),
        ));
    }
    let (id, what) = write_note(&project, &rel, &text, a.append)?;
    State::open(&project)?.touch_session(&cx.cwd.to_string_lossy())?;
    crate::decide::queue(
        &cx.home,
        &project,
        "sort",
        serde_json::json!({"id": id, "kind": "note", "text": text, "rel": project.rel(&project.note_file(&rel)),
                           "conversation": crate::state::conversation::key()}),
    );
    println!("ok {}/{} ({id}, {what})", project.name, rel.trim_end_matches(".md"));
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
    // a note that has grown to hold unrelated topics: one note each
    if let Some(t) = super::sleep::topics_of(&project, &rel) {
        println!("{t}");
    }
    for l in super::perceive::tail(&project) {
        println!("{l}");
    }
    Ok(())
}

/// `pg write "<words>"`: no place given. With the autonomous mode on, the
/// model sorts it in the background (a rule, a decision, a step, or a note
/// in its folder); off, it waits in inbox/.
fn plain_write(cx: &Context, words: &str) -> Result<()> {
    let project = cx.need_project()?;
    let mut text = words.trim().to_string();
    let warning = super::mask_all([&mut text]);
    let settings = crate::decide::settings::Settings::load(&cx.home);
    State::open(project)?.touch_session(&cx.cwd.to_string_lossy())?;
    let keyless = crate::decide::settings::key(&cx.home, settings.key_var()).is_none();
    if settings.mode == crate::decide::settings::Mode::Off
        || !settings.works(&project.name, "sort", "writes")
        || keyless
    {
        let rel = crate::decide::jobs::keep_in_inbox(project, &text)?;
        println!(
            "ok {}/{} (kept in inbox/: pg mv it to its folder, or write it with --rule, --decision, --error)",
            project.name,
            rel.trim_end_matches(".md")
        );
    } else {
        // on disk at once: nothing is lost if the model is down or pg stops
        let rel = crate::decide::jobs::keep_in_inbox(project, &text)?;
        crate::decide::queue(
            &cx.home,
            project,
            "sort",
            serde_json::json!({"plain": true, "text": text, "inbox": rel, "conversation": crate::state::conversation::key()}),
        );
        println!(
            "ok pg sorts it in the background (a rule, a decision, a step, or a note in its folder); it waits in {} meanwhile, and the next pg command says where it went",
            rel.trim_end_matches(".md")
        );
    }
    if let Some(w) = warning {
        println!("{w}");
    }
    Ok(())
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
    let bytes = match &kept {
        Kept::New { name, size: s } => {
            println!(
                "ok {}/{note}: {name} kept with it ({}); the note lists it under Attachments",
                project.name,
                size(*s)
            );
            *s
        }
        Kept::Version { name, size: s, old } => {
            println!(
                "ok {}/{note}: {name} changed, kept as the new version ({}); the old one is {old}",
                project.name,
                size(*s)
            );
            *s
        }
        Kept::Same { name } => {
            println!("ok {}/{note}: {name} is kept already, the same (nothing copied)", project.name);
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

/// A to-do ticked off or opened again, by "<note id>.<number>".
fn check(cx: &Context, done: &[String], open: &[String]) -> Result<()> {
    for (which, to) in done.iter().map(|w| (w, true)).chain(open.iter().map(|w| (w, false))) {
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
        let (_, text) =
            update_note(&project, &row.path, |note, _, _| Ok(crate::project::items::set_todo(&mut note.body, n, to)))?;
        match text {
            Some(t) => println!("ok {id}.{n} {}: {t}", if to { "done" } else { "open again" }),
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

/// A note's due date or its table changed: the note must be there.
fn note_items(cx: &Context, a: &Args) -> Result<()> {
    use crate::project::items;
    let Some(path) = a.path.as_deref() else {
        return Err(fail(USAGE, "say which note: pg write <note> --due 2026-12-01 (or --table ...)"));
    };
    let (project, row) = super::read::locate(cx, path)?;
    let shown = row.path.trim_end_matches(".md").to_string();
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
    if a.table.is_empty() {
        return Ok(());
    }
    let action = a.table[0].to_lowercase();
    let value = a.table[1..].join(" ");
    let under = a.under.as_deref();
    let (_, said) = update_note(&project, &row.path, |n, _, _| {
        let Some(t) = items::table(&n.body, under) else {
            return Ok(Err(match under {
                Some(h) => format!("{shown} has no table under {h:?}"),
                None => format!("{shown} has no table: write one in it first (| a | b |, then |---|---|)"),
            }));
        };
        let mut new = t.clone();
        let msg = match action.as_str() {
            "add" => {
                let row = items::cells(&value);
                if row.iter().all(|c| c.is_empty()) {
                    return Ok(Err("give the row: --table add \"a | b | c\"".to_string()));
                }
                // before pg's total row, if there is one
                let at = new.rows.iter().position(|r| items::is_total(r)).unwrap_or(new.rows.len());
                new.rows.insert(at, row);
                format!("a row added ({} now)", new.rows.len())
            }
            "sort" => {
                let (desc, name) = match value.trim().strip_prefix('-') {
                    Some(n) => (true, n),
                    None => (false, value.trim()),
                };
                let Some(k) = items::column(&t, name) else {
                    return Ok(Err(format!("no column {name:?}: {}", t.header.join(", "))));
                };
                let total: Vec<Vec<String>> = new.rows.iter().filter(|r| items::is_total(r)).cloned().collect();
                new.rows.retain(|r| !items::is_total(r));
                new.rows.sort_by(|x, y| {
                    let (a, b) =
                        (x.get(k).map(String::as_str).unwrap_or(""), y.get(k).map(String::as_str).unwrap_or(""));
                    let o = match (items::number(a), items::number(b)) {
                        (Some(p), Some(q)) => p.partial_cmp(&q).unwrap_or(std::cmp::Ordering::Equal),
                        _ => a.to_lowercase().cmp(&b.to_lowercase()),
                    };
                    if desc { o.reverse() } else { o }
                });
                new.rows.extend(total);
                format!("sorted by {}{}", t.header[k], if desc { ", highest first" } else { "" })
            }
            "sum" => {
                let Some(k) = items::column(&t, value.trim()) else {
                    return Ok(Err(format!("no column {:?}: {}", value.trim(), t.header.join(", "))));
                };
                new.rows.retain(|r| !items::is_total(r));
                let sum: f64 = new.rows.iter().filter_map(|r| r.get(k).and_then(|c| items::number(c))).sum();
                // the decimal mark the column uses
                let comma = new.rows.iter().filter_map(|r| r.get(k)).any(|c| items::decimal_comma(c));
                let mut total = vec![String::new(); t.header.len()];
                total[0] = "**Total**".into();
                let shown = if comma { items::cell_of(sum).replace('.', ",") } else { items::cell_of(sum) };
                if k > 0 {
                    total[k] = shown.clone();
                } else {
                    total[0] = format!("**Total** {shown}");
                }
                new.rows.push(total);
                format!("{} total: {shown}", t.header[k])
            }
            other => return Ok(Err(format!("--table takes add, sort or sum, not {other:?}"))),
        };
        n.body = items::replace(&n.body, &t, &new);
        Ok(Ok(msg))
    })?;
    match said {
        Ok(m) => println!("ok {shown}: {m}"),
        Err(e) => return Err(fail(USAGE, e)),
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
    let given: Vec<String> = a.path.iter().chain(a.text.iter()).cloned().collect();
    let value = if given.len() == 1 && given[0] == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s.trim_end_matches(['\r', '\n']).to_string()
    } else {
        given.join(" ")
    };
    if title.trim().is_empty() || value.trim().is_empty() {
        return Err(fail(USAGE, "a secret needs a title and a value: pg write --secret \"Npm Api\" <value>"));
    }
    let (s, new) = crate::project::env::set(project, title, value.trim())?;
    State::open(project)?.record(crate::state::journal::Did::Secret { title: s.title.clone(), new })?;
    println!(
        "ok {} {}: use ${} in pg run (pg run -- <command with ${}>)",
        s.show(),
        if new { "kept" } else { "replaced" },
        s.name,
        s.name
    );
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
        let text = record::rule_from(text, a.from.as_deref());
        match &a.supersedes {
            Some(old) => (
                "rule",
                record::rule_replacing(project, &text, a.group.as_deref(), old)
                    .map_err(|e| fail(NOT_FOUND, e.to_string()))?,
            ),
            None => ("rule", record::rule(project, &text, a.group.as_deref())?),
        }
    } else if let Some(text) = &a.decision {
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
    let state = State::open(project)?;
    state.record(crate::state::journal::Did::Write {
        kind: kind.to_string(),
        id: w.id.clone(),
        what: w.what.clone(),
    })?;
    state.touch_session(&cx.cwd.to_string_lossy())?;
    // the autonomous mode: whether it replaces an earlier one, whether it steers
    if w.what == "created" && a.supersedes.is_none() {
        let text = a.rule.as_deref().or(a.decision.as_deref()).or(a.error.as_deref()).unwrap_or("");
        let rel = crate::index::Index::open(project)?.note_by_ref(&w.id)?.map(|r| r.path).unwrap_or_default();
        crate::decide::queue(
            &cx.home,
            project,
            "sort",
            serde_json::json!({"id": w.id, "kind": kind, "text": text, "rel": rel,
                               "conversation": crate::state::conversation::key()}),
        );
    }
    println!("ok {} ({kind} {})", w.id, w.what);
    // the autonomous mode decides whether it replaces the one it is near:
    // the word rule's guess is not put before the agent then
    let checks = kind != "error"
        && a.supersedes.is_none()
        && crate::decide::settings::Settings::load(&cx.home).works(&project.name, "sort", "writes");
    let guess = |n: &str| n.starts_with("may contradict") || n.starts_with("nearly the same");
    for n in &w.notes {
        if !(checks && guess(n)) {
            println!("{n}");
        }
    }
    if checks && w.notes.iter().any(|n| guess(n)) {
        println!("pg checks in the background whether it replaces an earlier one (the next pg command says)");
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
fn confirm(cx: &Context, id: &str) -> Result<()> {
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

fn text_of(a: &Args) -> Result<String> {
    if let Some(f) = &a.file {
        return Ok(std::fs::read_to_string(f)?);
    }
    if a.text.len() == 1 && a.text[0] == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(s);
    }
    Ok(a.text.join(" "))
}
