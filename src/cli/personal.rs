//! Intentional local access to the owner's preferences, never the current
//! project's decisions, skills or transcript.

use super::{NOT_FOUND, USAGE, fail};
use crate::{
    output::{Budget, date_time, now},
    project::{
        Home,
        personal::{DEFAULT_CATEGORY, Label, Origin, Personal, Preference, fold},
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

fn ensure_local() -> Result<()> {
    ensure!(std::env::var_os(PROJECT_MCP).is_none(), "User is available through the local CLI, not project MCP");
    Ok(())
}

fn command(home: &Home, budget: usize, action: Command) -> Result<()> {
    ensure_local()?;
    match action {
        Command::List(filters) => list(home, budget, "", filters),
        Command::Find { query, filters } => {
            ensure!(!query.trim().is_empty(), "give a preference query");
            list(home, budget, &query, filters)
        }
        Command::Show { id } => {
            let p = Personal::load(home)?;
            let mut b = Budget::new(budget);
            let r = p.get(parse_id(&id)?)?;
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
    pub title: Option<String>,
    pub file: Option<PathBuf>,
}

pub(super) fn scoped_write(home: &Home, spec: UserWrite) -> Result<()> {
    ensure_local()?;
    let UserWrite { target, words, source, category, origin, mut title, file } = spec;
    let id_target = target.as_ref().is_some_and(|s| parse_id(s).is_ok());
    let editing = id_target && (file.is_some() || !words.is_empty() || title.is_some() || source.is_some());
    if editing {
        ensure!(category.is_none(), "move a User note with pg mv --user <id> <category>");
        ensure!(origin.is_none() || source.is_some(), "changing origin also requires --source");
        ensure!(file.is_none() || words.is_empty(), "choose replacement text or a file, not both");
        let text = match file {
            Some(ref file) => Some(note_file(home, file)?),
            None if !words.is_empty() => Some(input(words.join(" "))?),
            None => None,
        };
        return command(
            home,
            0,
            Command::Edit {
                id: target.expect("checked User note ID"),
                text,
                origin,
                source,
                title,
                reason: None,
                example: None,
                clear_reason: false,
                clear_example: false,
            },
        );
    }
    let source = source.context("saving to User requires --source (a brief owner request, not a transcript)")?;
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
    command(
        home,
        0,
        Command::Add {
            text,
            origin: origin.unwrap_or(Origin::Stated),
            source,
            title,
            reason: None,
            example: None,
            category,
            tags: Vec::new(),
        },
    )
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

fn list(home: &Home, budget: usize, query: &str, filters: Filters) -> Result<()> {
    let p = Personal::load(home)?;
    let category = filters.category.as_deref().map(|n| p.resolve(Label::Category, n)).transpose()?;
    let tag = filters.tag.as_deref().map(|n| p.resolve(Label::Tag, n)).transpose()?;
    let q = fold(query);
    let mut words: Vec<_> = q.split_whitespace().collect();
    words.sort_unstable();
    words.dedup();
    ensure!(words.len() <= 32 && q.len() <= 400, "use a shorter preference query");
    let mut found: Vec<_> = p
        .records
        .iter()
        .filter_map(|r| {
            if category.as_ref().is_some_and(|c| &r.category != c)
                || tag.as_ref().is_some_and(|t| !r.tags.contains(t))
                || filters.origin.is_some_and(|o| r.origin != o)
            {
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
    let cue_match = !words.is_empty() && category.is_none() && tag.is_none() && filters.origin.is_none() && {
        let cue = fold(&p.cue);
        words.iter().all(|w| cue.contains(w))
    };
    if found.is_empty() && !cue_match {
        if q.is_empty() && filters.category.is_none() && filters.tag.is_none() && filters.origin.is_none() {
            println!("No User notes. Save one with pg write --user \"text\" --source \"owner request\".");
            return Ok(());
        }
        return Err(fail(NOT_FOUND, "no matching User preferences"));
    }
    let mut b = Budget::new(budget);
    b.add(&format!("{} · owner-local User notes", p.display_name));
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
