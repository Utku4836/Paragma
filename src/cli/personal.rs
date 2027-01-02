//! Intentional local access to the owner's preferences, never the current
//! project's decisions, skills or transcript.

use super::{NOT_FOUND, USAGE, fail};
use crate::{
    output::{Budget, date_time, now},
    project::{
        Home,
        personal::{DEFAULT_CATEGORY, Label, Origin, Personal, Preference, fold, recall},
    },
};
use anyhow::{Context as _, Result, ensure};
use std::{
    io::Read as _,
    path::{Path, PathBuf},
};

pub(super) const PROJECT_MCP: &str = "PARAGMA_PROJECT_MCP";

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand)]
enum Command {
    /// List current owner-local preferences
    List(Filters),
    /// Find preferences by text, metadata, categories or tags
    Find {
        query: String,
        #[command(flatten)]
        filters: Filters,
    },
    /// Read one preference by its stable ID, for example p2
    Show { id: String },
    /// Save a preference with its explicit origin and source
    Add {
        /// Preference text, or "-" to read it from standard input
        text: String,
        #[arg(long, value_enum)]
        origin: Origin,
        #[arg(long)]
        source: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        example: Option<String>,
        #[arg(long)]
        category: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// Correct a preference while keeping its ID
    Edit {
        id: String,
        /// Replacement text, or "-" to read it from standard input
        text: Option<String>,
        #[arg(long, value_enum, requires = "source")]
        origin: Option<Origin>,
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        example: Option<String>,
        #[arg(long, conflicts_with = "reason")]
        clear_reason: bool,
        #[arg(long, conflicts_with = "example")]
        clear_example: bool,
    },
    /// Move a preference to an existing category
    Move { id: String, category: String },
    /// Replace a preference's tags (no tags removes them all)
    Retag {
        id: String,
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// Remove a preference from the owner's current memory
    Remove { id: String },
    /// Manage category names and apply changes to their preferences
    Category {
        #[command(subcommand)]
        action: Labels,
    },
    /// Manage tag names and update their links to preferences
    Tag {
        #[command(subcommand)]
        action: Labels,
    },
    /// Report or change the private display name; the User scope remains the same
    Name { label: Option<String> },
    /// Show or edit the legacy note, only on explicit request
    Cue {
        #[arg(long, conflicts_with = "clear")]
        set: Option<String>,
        #[arg(long)]
        clear: bool,
    },
}

#[derive(Default, clap::Args)]
struct Filters {
    #[arg(long)]
    category: Option<String>,
    #[arg(long)]
    tag: Option<String>,
    #[arg(long, value_enum)]
    origin: Option<Origin>,
}

#[derive(clap::Subcommand)]
enum Labels {
    List,
    Add { name: String },
    Rename { name: String, to: String },
    Merge { name: String, into: String },
    Remove { name: String },
}

pub fn run(home: &Home, budget: usize, args: Args) -> Result<()> {
    ensure_local()?;
    let mut action = args.command.unwrap_or(Command::List(Filters::default()));
    match &mut action {
        Command::Add { text, .. } | Command::Edit { text: Some(text), .. } => {
            *text = input(std::mem::take(text))?;
        }
        _ => {}
    }
    command(home, budget, action)
}

pub(super) fn ensure_local() -> Result<()> {
    ensure!(std::env::var_os(PROJECT_MCP).is_none(), "User is available through the local CLI, not project MCP");
    Ok(())
}

fn command(home: &Home, budget: usize, action: Command) -> Result<()> {
    ensure_local()?;
    match action {
        Command::List(filters) => list(home, budget, "", filters),
        // nothing asked for: all there is
        Command::Find { query, filters } => list(home, budget, &query, filters),
        Command::Show { id } => {
            let mut b = Budget::new(budget);
            let r = Personal::read_note(home, parse_id(&id)?)?;
            let tags = if r.tags.is_empty() { "none".into() } else { r.tags.join(", ") };
            let headed = b.add(&format!(
                "p{} · User (owner, local)\ncategory: {} · tags: {}\norigin: {}\ncreated: {} · updated: {}",
                r.id,
                r.category,
                tags,
                r.origin.label(),
                date_time(r.created),
                date_time(r.updated)
            ));
            let clipped = !headed
                || r.title.as_ref().is_some_and(|s| !b.add(&format!("title: {s}")))
                || !b.add(&format!("note: {}", r.text))
                || !b.add(&format!("source: {}", r.source))
                || r.reason.as_ref().is_some_and(|s| !b.add(&format!("reason: {s}")))
                || r.example.as_ref().is_some_and(|s| !b.add(&format!("example: {s}")));
            print!("{}", b.out);
            if clipped || b.out.is_empty() {
                println!("More: pg read --user p{} --budget {}", r.id, budget.saturating_mul(2).max(1200));
            }
            Ok(())
        }
        Command::Add { text, origin, source, title, reason, example, category, tags } => {
            let id = Personal::change(home, |p| {
                let category = match category {
                    Some(c) => crate::cli::personal::category(p, &c)?,
                    None => match p.resolve(Label::Category, DEFAULT_CATEGORY) {
                        Ok(c) => c,
                        Err(_) => p.add_label(Label::Category, DEFAULT_CATEGORY)?,
                    },
                };
                let tags = p.tags_for(&tags)?;
                let t = now();
                p.add(Preference {
                    id: 0,
                    text,
                    title,
                    category,
                    tags,
                    origin,
                    source,
                    reason,
                    example,
                    created: t,
                    updated: t,
                })
            })?;
            println!("Saved p{id} in User (owner, local).");
            Ok(())
        }
        Command::Edit { id, text, origin, source, title, reason, example, clear_reason, clear_example } => {
            let id = parse_id(&id)?;
            ensure!(
                text.is_some()
                    || origin.is_some()
                    || title.is_some()
                    || source.is_some()
                    || reason.is_some()
                    || example.is_some()
                    || clear_reason
                    || clear_example,
                "give replacement text or metadata to edit"
            );
            Personal::change(home, |p| {
                let r = p.get_mut(id)?;
                if let Some(text) = text {
                    r.text = text;
                }
                if title.is_some() {
                    r.title = title;
                }
                if let Some(source) = source {
                    r.source = source;
                }
                if let Some(origin) = origin {
                    r.origin = origin;
                }
                if reason.is_some() || clear_reason {
                    r.reason = reason;
                }
                if example.is_some() || clear_example {
                    r.example = example;
                }
                r.updated = now().max(r.updated);
                Ok(())
            })?;
            println!("Updated p{id}.");
            Ok(())
        }
        Command::Move { id, category } => {
            let id = parse_id(&id)?;
            Personal::change(home, |p| {
                let category = crate::cli::personal::category(p, &category)?;
                let r = p.get_mut(id)?;
                r.category = category;
                r.updated = now().max(r.updated);
                Ok(())
            })?;
            println!("Moved p{id}.");
            Ok(())
        }
        Command::Retag { id, tags } => {
            let id = parse_id(&id)?;
            Personal::change(home, |p| {
                let tags = p.tags_for(&tags)?;
                let r = p.get_mut(id)?;
                r.tags = tags;
                r.updated = now().max(r.updated);
                Ok(())
            })?;
            println!("Updated tags for p{id}.");
            Ok(())
        }
        Command::Remove { id } => {
            let id = parse_id(&id)?;
            Personal::change(home, |p| p.remove(id))?;
            crate::project::personal::store::forget_replaced(home, id)?;
            println!("Removed p{id} from User.");
            Ok(())
        }
        Command::Category { action } => labels(home, Label::Category, action),
        Command::Tag { action } => labels(home, Label::Tag, action),
        Command::Name { label } => {
            if let Some(label) = label {
                Personal::change(home, |p| p.rename(&label))?;
                println!("Updated the User display name.");
            } else {
                println!("{}", Personal::load(home)?.display_name);
            }
            Ok(())
        }
        Command::Cue { set, clear } => {
            if set.is_some() || clear {
                let cue = set.map(input).transpose()?.unwrap_or_default();
                ensure!(cue.len() <= 16 * 1024, "shared cue exceeds 16 KiB");
                Personal::change(home, |p| {
                    p.cue = cue;
                    Ok(())
                })?;
                println!("Updated the local legacy note in User.");
            } else {
                let cue = Personal::load(home)?.cue;
                let clipped = crate::output::clip(&cue, budget.saturating_mul(3));
                if clipped.is_empty() {
                    println!("No legacy note. User memory is read only on request.");
                } else {
                    println!("Legacy note (User, local only):\n{clipped}");
                }
            }
            Ok(())
        }
    }
}

/// How one is kept, wherever pg says that something is missing.
const KEEP_ONE: &str = "pg write --user \"<one sentence>\" --why \"...\"";

/// The personal notes a search of a project's memory is also about.
pub(super) fn beside(home: &Home, query: &str) -> Vec<String> {
    if ensure_local().is_err() || !crate::settings::Settings::load(home).personal {
        return Vec::new();
    }
    recall::asked(home, query).unwrap_or_default()
}

/// A line for the lists of a project: that there is a personal memory too.
pub(super) fn count_line(home: &Home) -> Option<String> {
    if ensure_local().is_err() || !crate::settings::Settings::load(home).personal {
        return None;
    }
    let n = Personal::load(home).ok()?.records.len();
    Some(match n {
        0 => format!("personal memory (about the user, in every project): empty; {KEEP_ONE}"),
        n => format!(
            "personal memory (about the user, in every project): {}: pg ls --user",
            crate::output::count(n as i64, "note")
        ),
    })
}

/// Whether `id` ("p3") is a note of the personal memory an agent may read
/// here.
pub(super) fn has(home: &Home, id: &str) -> bool {
    ensure_local().is_ok()
        && parse_id(id).is_ok_and(|n| Personal::load(home).is_ok_and(|p| p.get(n).is_ok()))
        && crate::settings::Settings::load(home).personal
}

pub(super) fn scoped_find(home: &Home, budget: usize, query: String) -> Result<()> {
    command(home, budget, Command::Find { query, filters: Filters::default() })
}

pub(super) fn scoped_list(home: &Home, budget: usize, category: Option<String>) -> Result<()> {
    command(home, budget, Command::List(Filters { category, ..Filters::default() }))
}

pub(super) fn scoped_read(home: &Home, budget: usize, id: String) -> Result<()> {
    command(home, budget, Command::Show { id })
}

pub(super) fn scoped_remove(home: &Home, id: String) -> Result<()> {
    command(home, 0, Command::Remove { id })
}

pub(super) fn scoped_move(home: &Home, id: String, category: String) -> Result<()> {
    command(home, 0, Command::Move { id, category })
}

pub(super) struct UserWrite {
    pub target: Option<String>,
    pub words: Vec<String>,
    pub source: Option<String>,
    pub category: Option<String>,
    pub origin: Option<Origin>,
    /// Commands it comes right before.
    pub before: Option<String>,
    pub force: recall::Force,
    pub why: Option<String>,
    /// How the user would bring it up.
    pub asked: Vec<String>,
    pub title: Option<String>,
    pub file: Option<PathBuf>,
}

pub(super) fn scoped_write(home: &Home, spec: UserWrite) -> Result<()> {
    ensure_local()?;
    let UserWrite { target, words, source, category, origin, before, force, why, asked, mut title, file } = spec;
    let asked = (!asked.is_empty())
        .then(|| asked.iter().map(|q| crate::output::one_line(q.trim(), 200)).collect::<Vec<_>>().join("\n"));
    refuse_keys(asked.as_deref().unwrap_or_default())?;
    let id_target = target.as_ref().is_some_and(|s| parse_id(s).is_ok());
    if id_target {
        let details =
            before.is_some() || force != recall::Force::Say || category.is_some() || why.is_some() || asked.is_some();
        ensure!(
            details || file.is_some() || !words.is_empty() || title.is_some() || source.is_some(),
            "say what changes in it: pg write --user p2 \"the new text\" (or --why, --before, --title)"
        );
        ensure!(origin.is_none() || source.is_some(), "changing origin also requires --source");
        ensure!(file.is_none() || words.is_empty(), "choose replacement text or a file, not both");
        let text = match file {
            Some(ref file) => Some(note_file(home, file)?),
            None if !words.is_empty() => Some(input(words.join(" "))?),
            None => None,
        };
        refuse_keys(text.as_deref().unwrap_or_default())?;
        let id = parse_id(target.as_deref().unwrap_or_default())?;
        change_note(
            home,
            id,
            |r| {
                r.text = text.unwrap_or(std::mem::take(&mut r.text));
                r.title = title.or(r.title.take());
                r.reason = why.or(r.reason.take());
                r.example = asked.or(r.example.take());
                r.source = source.unwrap_or(std::mem::take(&mut r.source));
                r.origin = origin.unwrap_or(r.origin);
            },
            category.as_deref(),
            before.as_deref(),
            force,
        )?;
        println!("Updated p{id}.");
        return Ok(());
    }
    let source = source.unwrap_or_else(|| "said in a conversation".into());
    let text = if let Some(file) = file {
        ensure!(target.is_none() && words.is_empty(), "give a User note ID to edit a file, or omit the ID to create");
        if title.is_none() {
            title = file.file_stem().and_then(|s| s.to_str()).map(|s| crate::output::one_line(s, 50));
        }
        note_file(home, &file)?
    } else {
        let mut text = target.context("give text, '-' for standard input, or --file")?;
        if !words.is_empty() {
            text.push(' ');
            text.push_str(&words.join(" "));
        }
        input(text)?
    };
    refuse_keys(&text)?;
    let origin = origin.unwrap_or(Origin::Stated);
    // the same said again is kept once; the user's own word settles a guess
    let there = Personal::load(home)?;
    let near = recall::near(home, &there, &text).unwrap_or_default();
    let same = near.iter().find(|(_, r)| crate::record::same_words(&r.text, &text));
    let close = same.or(near.first().filter(|(close, _)| *close >= recall::SAME));
    // a guess never changes what the user said
    if let Some((_, old)) = close.filter(|(_, r)| same.is_some() || origin == Origin::Stated || r.origin == origin) {
        let word = old.origin == Origin::Inferred && origin == Origin::Stated;
        // all but the same words may say the opposite: the newer ones hold
        let said = same.is_none().then(|| old.text.clone());
        let details = before.is_some()
            || force != recall::Force::Say
            || why.is_some()
            || title.is_some()
            || category.is_some()
            || asked.is_some();
        if let Some(before) = &said {
            crate::project::personal::store::keep_replaced(home, old.id, before)?;
        }
        if word || details || said.is_some() {
            change_note(
                home,
                old.id,
                |r| {
                    r.origin = if word { origin } else { r.origin };
                    r.title = title.or(r.title.take());
                    r.reason = why.or(r.reason.take());
                    r.example = asked.or(r.example.take());
                    if said.is_some() {
                        r.text = text;
                    }
                },
                category.as_deref(),
                before.as_deref(),
                force,
            )?;
        }
        match said {
            Some(said) => println!(
                "Saved in p{}, which said much the same: {} (kept in user/replaced.md; two different things? pg write --user p{} \"<its old text>\", and this one in other words). Tell the user in one line what you kept.",
                old.id,
                crate::output::one_line(&said, 600),
                old.id
            ),
            None if word => println!("ok p{}: the user's word now, no longer a guess", old.id),
            None if details => println!("Updated p{}: kept already, with what is new.", old.id),
            None => println!("kept already: {}", recall::line(old).trim_start_matches("- ")),
        }
        return Ok(());
    }
    let category = category.unwrap_or_else(|| {
        let of = if origin == Origin::Inferred { "Observations" } else { "Preferences" };
        if force != recall::Force::Say || before.is_some() { "Rules".into() } else { of.to_string() }
    });
    let id = Personal::change(home, |p| {
        let category = self::category(p, &category)?;
        let tags = recall::tags(p, before.as_deref(), force)?;
        let t = now();
        p.add(Preference {
            id: 0,
            text,
            title,
            category,
            tags,
            origin,
            source,
            reason: why,
            example: asked,
            created: t,
            updated: t,
        })
    })?;
    println!("Saved p{id} in User (owner, local). Tell the user in one line what you kept.");
    for (_, r) in near.iter().filter(|(close, _)| *close >= recall::SUBJECT).take(2) {
        println!(
            "on the same subject: {} (if this one replaces it: pg rm --user p{})",
            recall::line(r).trim_start_matches("- "),
            r.id
        );
    }
    Ok(())
}

fn refuse_keys(text: &str) -> Result<()> {
    ensure!(
        crate::record::secrets::mask(text).1.is_empty(),
        "this holds a key or a password: personal memory does not keep one (pg write --secret)"
    );
    Ok(())
}

/// Changes a note: `change`, then its category and when it is brought.
fn change_note(
    home: &Home,
    id: u64,
    change: impl FnOnce(&mut Preference),
    category: Option<&str>,
    before: Option<&str>,
    force: recall::Force,
) -> Result<()> {
    Personal::change(home, |p| {
        let category = category.map(|c| self::category(p, c)).transpose()?;
        let mut tags = p.get(id)?.tags.clone();
        if before.is_some() || force != recall::Force::Say {
            // when it comes is said anew; other tags stay
            tags.retain(|t| !t.starts_with(recall::BEFORE) && t != recall::MUST && t != recall::ASK);
            tags.extend(recall::tags(p, before, force)?);
        }
        let r = p.get_mut(id)?;
        change(r);
        r.category = category.unwrap_or(std::mem::take(&mut r.category));
        r.tags = tags;
        r.updated = now().max(r.updated);
        Ok(())
    })
}

/// Tokens about the owner at the start of a conversation: some forty short
/// notes, or ten.
pub(crate) const CARD: usize = 900;
const SHORT_CARD: usize = 250;

/// The owner's card, and once a week what in it waits for their word.
/// Nothing for apps that reach pg over MCP: personal memory stays with the
/// local command line.
pub(crate) fn card(home: &Home, state: &crate::state::State) -> Vec<String> {
    let settings = crate::settings::Settings::load(home);
    if ensure_local().is_err() || !settings.personal {
        return Vec::new();
    }
    let short = settings.mode != "normal";
    let mut out = card_of(home, if short { SHORT_CARD } else { CARD });
    if !out.is_empty() && state.claim("personal-upkeep", &(now() / (7 * 86_400)).to_string()).unwrap_or(false) {
        let waits = recall::upkeep(home, now()).unwrap_or_default().len();
        if waits > 0 {
            out.push(format!(
                "{} in personal memory for the user to settle: pg ls --user --review",
                crate::output::count(waits as i64, "thing")
            ));
        }
    }
    out
}

/// With nothing kept yet, that there is a place for it: an agent that never
/// hears of it keeps nothing.
pub(crate) fn card_of(home: &Home, tokens: usize) -> Vec<String> {
    // a memory that cannot be read is not an empty one
    let Ok(mut out) = recall::card(home, tokens) else { return Vec::new() };
    if out.is_empty() {
        return vec![format!(
            "about the user, in every project: nothing kept yet. When they state a lasting wish, correct how you work or tell something worth knowing next time, keep it at once: {KEEP_ONE}"
        )];
    }
    out.insert(0, "about the user, in every project (personal memory; what they say now comes first; more: pg find --user \"<topic>\"):".into());
    out
}

/// Messages of the user after which a conversation that kept nothing about
/// them is asked once whether there was something; then after twice as many
/// more, and so on. What the user says is not judged here: the agent heard
/// it. (Meaning does not tell a lasting wish apart: of 276 real messages
/// compared with fifteen examples of one, none came out right.)
const ASK_AFTER: u64 = 10;

/// Counts a message of the user; the reminder, when it is time for it.
pub(super) fn reminder(home: &Home, state: &crate::state::State) -> Result<Option<String>> {
    let key = format!("personal-asked:{}", crate::state::conversation::key());
    let kept = Personal::load(home)?.records.iter().map(|r| r.updated).max().unwrap_or(0);
    let was: Vec<u64> =
        state.get(&key).map(|v| v.split(' ').filter_map(|n| n.parse().ok()).collect()).unwrap_or_default();
    let (mut said, mut after) = match was[..] {
        // something was kept since: it starts anew
        [said, after, at] if at == kept as u64 => (said, after),
        _ => (0, ASK_AFTER),
    };
    said += 1;
    let now = said >= after;
    if now {
        (said, after) = (0, after * 2);
    }
    state.set(&key, &format!("{said} {after} {kept}"))?;
    Ok(now.then(|| {
        format!(
            "Paragma: nothing about the user was kept for a while. If in this conversation they stated a lasting wish, corrected how you work or told something true in every project, keep it now ({KEEP_ONE}) and say so in one line; if not, go on without a word."
        )
    }))
}

/// For a conversation whose earlier part was just summed up: what the user
/// said is still there, in the summary.
pub(super) const AFTER_SUMMARY: &str = "the summary above holds what the user said: a lasting wish or a correction in it that the notes above do not have is kept now, with pg write --user";

/// Guesses and doubles, for the owner to settle.
pub(super) fn review(home: &Home) -> Result<()> {
    ensure_local()?;
    let all = recall::upkeep(home, now())?;
    if all.is_empty() {
        println!("nothing to settle in personal memory");
    }
    for l in all {
        println!("{l}");
    }
    Ok(())
}

/// A guess the user agreed with is their own word from now on.
pub(super) fn confirm(home: &Home, id: &str) -> Result<()> {
    ensure_local()?;
    let n = parse_id(id)?;
    let was = Personal::change(home, |p| {
        let r = p.get_mut(n)?;
        let was = std::mem::replace(&mut r.origin, Origin::Stated);
        r.updated = now().max(r.updated);
        Ok(was)
    })?;
    println!(
        "ok p{n}: {}",
        if was == Origin::Inferred { "the user's word now, no longer a guess" } else { "confirmed" }
    );
    Ok(())
}

fn note_file(home: &Home, requested: &Path) -> Result<String> {
    let here = std::env::current_dir().and_then(|p| p.canonicalize())?;
    let requested = here.join(requested);
    let path = requested.canonicalize().context("locate a User import file")?;
    let scope = crate::project::personal::ProjectBoundary::new(&home.root);
    ensure!(
        path.starts_with(&here)
            && !scope.excludes(&path)
            && scope.data_location(&path) != Some(true)
            && std::fs::symlink_metadata(&requested)?.is_file(),
        "choose an ordinary text file below the working folder, outside Paragma's data tree"
    );
    ensure!(
        path.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("md") || s.eq_ignore_ascii_case("txt")),
        "User file imports support Markdown and plain text"
    );
    let f = std::fs::File::open(&path)?;
    let meta = f.metadata()?;
    ensure!(meta.is_file() && meta.len() <= 4096, "User import exceeds 4 KiB");
    let mut text = String::new();
    f.take(4097).read_to_string(&mut text)?;
    ensure!(text.len() <= 4096 && text.trim() != "-", "User import must be plain text, not a standard-input marker");
    Ok(text)
}

fn category(person: &mut Personal, name: &str) -> Result<String> {
    match person.resolve(Label::Category, name) {
        Ok(known) => Ok(known),
        Err(_) => person.add_label(Label::Category, name),
    }
}

fn parse_id(id: &str) -> Result<u64> {
    id.strip_prefix('p')
        .and_then(|n| n.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .ok_or_else(|| fail(USAGE, "give a preference ID such as p2"))
}

fn input(text: String) -> Result<String> {
    if text != "-" {
        return Ok(text);
    }
    let mut text = String::new();
    std::io::stdin().take(16 * 1024 + 1).read_to_string(&mut text)?;
    ensure!(text.len() <= 16 * 1024, "input exceeds 16 KiB");
    Ok(text)
}

fn labels(home: &Home, axis: Label, action: Labels) -> Result<()> {
    let count = match action {
        Labels::List => {
            let p = Personal::load(home)?;
            let mut labels = p.labels(axis).to_vec();
            labels.sort_by_key(|s| fold(s));
            if labels.is_empty() {
                println!("No labels.");
            } else {
                println!("{}", labels.join("\n"));
            }
            return Ok(());
        }
        Labels::Add { name } => {
            Personal::change(home, |p| p.add_label(axis, &name))?;
            0
        }
        Labels::Rename { name, to } => Personal::change(home, |p| p.reassign_label(axis, &name, &to, false))?,
        Labels::Merge { name, into } => Personal::change(home, |p| p.reassign_label(axis, &name, &into, true))?,
        Labels::Remove { name } => Personal::change(home, |p| p.remove_label(axis, &name))?,
    };
    println!("Updated labels; {} affected.", crate::output::count(count as i64, "preference"));
    Ok(())
}

/// The notes a search asks for: those that hold its words, then those close
/// in meaning. When there are none, all of them: a personal memory is short,
/// and "nothing found" would read as "nothing kept".
fn list(home: &Home, budget: usize, query: &str, filters: Filters) -> Result<()> {
    let p = Personal::load(home)?;
    let category = filters.category.as_deref().map(|n| p.resolve(Label::Category, n)).transpose()?;
    let tag = filters.tag.as_deref().map(|n| p.resolve(Label::Tag, n)).transpose()?;
    let q = fold(query);
    let mut words: Vec<_> = q.split_whitespace().collect();
    words.sort_unstable();
    words.dedup();
    ensure!(words.len() <= 32 && q.len() <= 400, "use a shorter preference query");
    let kept = |r: &Preference| {
        category.as_ref().is_none_or(|c| &r.category == c)
            && tag.as_ref().is_none_or(|t| r.tags.contains(t))
            && filters.origin.is_none_or(|o| r.origin == o)
    };
    let mut found: Vec<_> = p
        .records
        .iter()
        .filter_map(|r| {
            if !kept(r) {
                return None;
            }
            if words.is_empty() {
                return Some((0, r));
            }
            let text = fold(&r.text);
            let details = fold(&format!(
                "{} {} {} {} {} {}",
                r.title.as_deref().unwrap_or(""),
                r.category,
                r.tags.join(" "),
                r.source,
                r.reason.as_deref().unwrap_or(""),
                r.example.as_deref().unwrap_or("")
            ));
            if !words.iter().all(|w| text.contains(w) || details.contains(w)) {
                return None;
            }
            let score = words.iter().filter(|w| text.contains(**w)).count() + usize::from(text.contains(&q)) * 2;
            Some((score, r))
        })
        .collect();
    found.sort_by_key(|(score, r)| std::cmp::Reverse((*score, r.updated, r.id)));
    if !words.is_empty() {
        let near = recall::near(home, &p, query).unwrap_or_default();
        for (_, r) in near.into_iter().filter(|(close, r)| *close >= recall::ASKED && kept(r)) {
            if !found.iter().any(|(_, f)| f.id == r.id) {
                found.push((0, r));
            }
        }
    }
    let cue_match = !words.is_empty() && category.is_none() && tag.is_none() && filters.origin.is_none() && {
        let cue = fold(&p.cue);
        words.iter().all(|w| cue.contains(w))
    };
    if found.is_empty() && !cue_match {
        if p.records.is_empty() {
            println!("personal memory is empty: {KEEP_ONE}");
            return Ok(());
        }
        found = p.records.iter().filter(|r| kept(r)).map(|r| (0, r)).collect();
        found.sort_by_key(|(_, r)| std::cmp::Reverse((r.updated, r.id)));
        if found.is_empty() {
            return Err(fail(NOT_FOUND, "no personal note there (pg ls --user lists all)"));
        }
        println!("no personal note is close to {query:?}; all there are:");
    }
    let mut b = Budget::new(budget);
    b.add(&format!("{} · personal memory: about the user, in every project", p.display_name));
    let mut shown = 0;
    for (_, r) in &found {
        if b.add(&format!(
            "p{} [{} · {}] {}",
            r.id,
            r.category,
            r.origin.label(),
            crate::output::one_line(r.title.as_ref().unwrap_or(&r.text), 110)
        )) {
            shown += 1;
        } else {
            break;
        }
    }
    if cue_match {
        b.add("The local legacy note also matches (pg personal cue).");
    }
    if found.len() > shown {
        b.add(&format!("{} more. Increase --budget to see them.", found.len() - shown));
    }
    print!("{}", b.out);
    Ok(())
}
