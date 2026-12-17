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
use anyhow::{Result, ensure};
use std::io::Read as _;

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
    /// Show or edit the short shared cue inherited from preferences.md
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
    ensure!(
        std::env::var_os(PROJECT_MCP).is_none(),
        "Personal Brain is available through the local CLI, not project MCP"
    );
    match args.command.unwrap_or(Command::List(Filters::default())) {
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
                "p{} · Personal Brain (owner, local)\ncategory: {} · tags: {}\norigin: {}\ncreated: {} · updated: {}",
                r.id,
                r.category,
                tags,
                r.origin.label(),
                date_time(r.created),
                date_time(r.updated)
            ));
            let clipped = !headed
                || !b.add(&format!("preference: {}", r.text))
                || !b.add(&format!("source: {}", r.source))
                || r.reason.as_ref().is_some_and(|s| !b.add(&format!("reason: {s}")))
                || r.example.as_ref().is_some_and(|s| !b.add(&format!("example: {s}")));
            print!("{}", b.out);
            if clipped || b.out.is_empty() {
                println!("More: pg personal show p{} --budget {}", r.id, budget.saturating_mul(2).max(1200));
            }
            Ok(())
        }
        Command::Add { text, origin, source, reason, example, category, tags } => {
            let text = input(text)?;
            let id = Personal::change(home, |p| {
                let category = match category {
                    Some(c) => p.resolve(Label::Category, &c)?,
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
            println!("Saved p{id} in Personal Brain (owner, local).");
            Ok(())
        }
        Command::Edit { id, text, origin, source, reason, example, clear_reason, clear_example } => {
            let id = parse_id(&id)?;
            ensure!(
                text.is_some()
                    || origin.is_some()
                    || source.is_some()
                    || reason.is_some()
                    || example.is_some()
                    || clear_reason
                    || clear_example,
                "give replacement text or metadata to edit"
            );
            let text = text.map(input).transpose()?;
            Personal::change(home, |p| {
                let r = p.get_mut(id)?;
                if let Some(text) = text {
                    r.text = text;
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
                let category = p.resolve(Label::Category, &category)?;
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
            println!("Removed p{id} from Personal Brain.");
            Ok(())
        }
        Command::Category { action } => labels(home, Label::Category, action),
        Command::Tag { action } => labels(home, Label::Tag, action),
        Command::Cue { set, clear } => {
            if set.is_some() || clear {
                let cue = set.map(input).transpose()?.unwrap_or_default();
                ensure!(cue.len() <= 16 * 1024, "shared cue exceeds 16 KiB");
                Personal::change(home, |p| {
                    p.cue = cue;
                    Ok(())
                })?;
                println!("Updated the shared cue.");
            } else {
                let cue = Personal::load(home)?.cue;
                let clipped = crate::output::clip(&cue, budget.saturating_mul(3));
                if clipped.is_empty() {
                    println!("No shared cue. Saved Personal Brain preferences are read only on request.");
                } else {
                    println!("Shared cue (a short excerpt may appear in project briefs):\n{clipped}");
                }
            }
            Ok(())
        }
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
                "{} {} {} {} {}",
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
            println!("No Personal Brain preferences. Use pg personal add to save one explicitly.");
            return Ok(());
        }
        return Err(fail(NOT_FOUND, "no matching Personal Brain preferences"));
    }
    let mut b = Budget::new(budget);
    b.add("Personal Brain · owner-local preferences");
    let mut shown = 0;
    for (_, r) in &found {
        if b.add(&format!(
            "p{} [{} · {}] {}",
            r.id,
            r.category,
            r.origin.label(),
            crate::output::one_line(&r.text, 110)
        )) {
            shown += 1;
        } else {
            break;
        }
    }
    if cue_match {
        b.add("The existing shared cue also matches (pg personal cue).");
    }
    if found.len() > shown {
        b.add(&format!("{} more. Increase --budget to see them.", found.len() - shown));
    }
    print!("{}", b.out);
    Ok(())
}
