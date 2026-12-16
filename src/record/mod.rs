//! Knowledge records: rules, decisions and errors (`pg write --rule`,
//! `--decision`, `--error`). Paragma puts each in its place (rules.md,
//! decisions/, errors/) with its fields, and keeps one record per thing:
//! - the same rule, decision or error written again updates the one memory
//!   has (an error counts how often it was seen);
//! - a close error is linked to the one it resembles;
//! - a decision that seems to contradict one on the same subject is pointed
//!   out, with how to mark it as replacing that one;
//! - a record nearly the same as one memory has is said at once, with how
//!   to update that one instead;
//! - an error seen again and again is said to be worth a lesson (a skill in
//!   the project's skills folder).

pub mod related;
pub mod secrets;
pub mod signature;
pub mod upkeep;

use crate::embed;
use crate::index::{Index, Piece, update_note};
use crate::note::{Kind, Note, Value, rule_line};
use crate::output::{date, now, one_line};
use crate::project::Project;
use anyhow::{Result, bail};

// Similarity is the larger of meaning (cosine) and shared words (Jaccard).
// Measured on pairs: the same rule reworded 0.96, "refund window 30 days"
// and "... 14 days" 0.76, "database is locked (5)" and "sqlite: database
// is locked" 0.86, "checksum mismatch: got <hex>" and "checksum mismatch
// in testdata" 0.66, unrelated pairs below 0.4.

/// A rule this close to an existing one is that rule reworded.
const SAME_RULE: f32 = 0.93;
/// A decision this close is the same decision again.
const SAME_DECISION: f32 = 0.95;
/// A decision with the same title is the same one from this close.
const SAME_TITLED_DECISION: f32 = 0.85;
/// Decisions this close are about the same subject: worth checking for a
/// contradiction.
const SAME_SUBJECT: f32 = 0.65;
/// A rule or decision this close, not the same, is nearly the same: said,
/// so the agent updates that one instead of keeping two.
const NEARLY_SAME: f32 = 0.82;
/// An error this close (or with the same signature) is the same error.
const SAME_ERROR: f32 = 0.92;
/// An error this close is related: linked, not merged.
const RELATED_ERROR: f32 = 0.65;
/// An error (with the errors linked to it) seen this often is worth a
/// lesson: a skill in the project's skills folder.
pub const PROMOTE_SEEN: i64 = 3;

pub const RULES_FILE: &str = "rules.md";
/// Rules another one replaced: kept, readable, not in force.
pub const RULES_REPLACED_FILE: &str = "rules-replaced.md";

/// Where a record's text came from, as `pg write --from` names it, said as
/// pg says it ("a web page"). None: the agent's own (said nothing of).
pub fn source(from: &str) -> Option<&'static str> {
    match from {
        "user" => Some("the user"),
        "web" => Some("a web page"),
        "tool" => Some("a tool's output"),
        _ => None,
    }
}

/// Whether a source is outside the conversation (a page, a tool): its text
/// is not put before the next one as if it were the project's own.
pub fn outside(said: &str) -> bool {
    matches!(said, "a web page" | "a tool's output" | STEERS)
}

/// The source pg's autonomous mode gives text that reads like instructions
/// aimed at an agent: named, never quoted, like a page's.
pub const STEERS: &str = "text aimed at an agent";

/// A rule's text with where it came from, when that is outside.
pub fn rule_from(text: &str, from: Option<&str>) -> String {
    match from.and_then(source).filter(|s| outside(s)) {
        Some(s) => format!("{} (from {s})", text.trim()),
        None => text.to_string(),
    }
}

/// The outside source a rule's line names ("a web page"), if any.
pub fn rule_source(text: &str) -> Option<&'static str> {
    ["a web page", "a tool's output"].into_iter().find(|s| text.trim_end().ends_with(&format!("(from {s})")))
}
const DEFAULT_GROUP: &str = "General";

/// What a record write did.
pub struct Written {
    pub id: String,
    /// "created", "updated: the same rule as before", ...
    pub what: String,
    /// More worth telling: a possible contradiction, a rule to make.
    pub notes: Vec<String>,
}

pub struct DecisionInput<'a> {
    pub text: &'a str,
    pub title: Option<&'a str>,
    pub why: Option<&'a str>,
    pub alternatives: Option<&'a str>,
    pub supersedes: Option<&'a str>,
    /// The code's commit now: what the decision was made against.
    pub commit: Option<String>,
}

pub struct ErrorInput<'a> {
    /// The error line as seen.
    pub line: &'a str,
    pub cause: Option<&'a str>,
    pub fix: Option<&'a str>,
    pub files: Vec<String>,
    /// The functions it is about ("Refund", "Cart.Total").
    pub symbols: Vec<String>,
    /// The code's commit now: what it was last seen with.
    pub commit: Option<String>,
    /// The state of its code now (code/stale.rs).
    pub code_state: Option<String>,
    /// Written by pg itself (cli/act.rs): never taken as confirming a draft.
    pub draft: bool,
}

/// A rule that replaces another: the new one written, the old one's line
/// moved to rules-replaced.md with its end and successor (readable, not in
/// force).
pub fn rule_replacing(project: &Project, text: &str, group: Option<&str>, old: &str) -> Result<Written> {
    let rules = crate::project::files::read_text(&project.note_file(RULES_FILE)).unwrap_or_default();
    let had = Note::parse(&rules).body.lines().filter_map(rule_line).any(|(id, _)| id == old);
    if !had {
        bail!("no rule {old:?} in force to replace (pg find lists rules)");
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let group = group.unwrap_or(DEFAULT_GROUP);
    let mut gone = String::new();
    let (_, id) = update_note(project, RULES_FILE, |n, _, index| {
        let id = index.next_id(Kind::Rule)?;
        let lines: Vec<String> = n
            .body
            .lines()
            .filter(|l| match rule_line(l) {
                Some((rid, t)) if rid == old => {
                    gone = t.to_string();
                    false
                }
                _ => true,
            })
            .map(str::to_string)
            .collect();
        n.body = lines.join("\n");
        let section = n.section(group).unwrap_or_default();
        let line = format!("- {id}: {text}");
        n.set_section(group, &if section.is_empty() { line } else { format!("{section}\n{line}") });
        Ok(id)
    })?;
    update_note(project, RULES_REPLACED_FILE, |n, exists, _| {
        if !exists {
            n.props.set_text("type", Kind::Rule.as_str());
            n.props.set_text("title", "Rules replaced");
            n.props.set_text("status", "superseded");
        }
        let section = n.section(DEFAULT_GROUP).unwrap_or_default();
        let line = format!("- {old}: {gone} (until {}, replaced by {id})", date(now()));
        n.set_section(DEFAULT_GROUP, &if section.is_empty() { line } else { format!("{section}\n{line}") });
        Ok(())
    })?;
    Ok(Written { id: id.clone(), what: "created".into(), notes: vec![format!("{old} is now replaced by {id}")] })
}

pub fn rule(project: &Project, text: &str, group: Option<&str>) -> Result<Written> {
    write_rule(project, text, group, true)
}

// A proposal is allowed to add a rule, not rewrite the closest existing
// one and then report a duplicate. Explicit writes still update in place.
pub(crate) fn add_rule(project: &Project, text: &str) -> Result<Written> {
    write_rule(project, text, None, false)
}

fn write_rule(project: &Project, text: &str, group: Option<&str>, update: bool) -> Result<Written> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" "); // a rule is one line
    let near = nearest(&Index::open(project)?, Kind::Rule, &text)?;
    // never "the same" when one says no where the other does not
    let same = near.as_ref().filter(|p| p.1 >= SAME_RULE && !contradicts(&p.0.text, &text));
    let mut notes = Vec::new();
    if let Some((piece, _)) = near.as_ref().filter(|p| p.1 >= SAME_SUBJECT && contradicts(&p.0.text, &text)) {
        notes.push(format!(
            "may contradict {} ({}); if this one replaces it: pg rm {}",
            piece.id,
            one_line(&piece.text, 70),
            piece.id
        ));
    }
    if same.is_none()
        && let Some((piece, _)) = near.as_ref().filter(|p| p.1 >= NEARLY_SAME && !contradicts(&p.0.text, &text))
    {
        notes.push(format!(
            "nearly the same as {} ({}): if it is that rule, keep one (pg rm {} or this one)",
            piece.id,
            one_line(&piece.text, 70),
            piece.id
        ));
    }
    if let Some((piece, _)) = same {
        if !update {
            bail!("already a rule: {}", piece.id);
        }
        update_note(project, &piece.path, |n, _, _| {
            let lines: Vec<String> = n
                .body
                .lines()
                .map(|l| match rule_line(l) {
                    Some((id, _)) if id == piece.id => format!("- {id}: {text}"),
                    _ => l.to_string(),
                })
                .collect();
            n.body = lines.join("\n");
            Ok(())
        })?;
        return Ok(Written { id: piece.id.clone(), what: "updated: the same rule as before".into(), notes });
    }
    let group = group.unwrap_or(DEFAULT_GROUP);
    let (_, id) = update_note(project, RULES_FILE, |n, exists, index| {
        // The earlier search supplies useful comparisons, but another
        // writer may have inserted the same rule before we took the lock.
        if !update
            && let Some((same, _)) =
                nearest(index, Kind::Rule, &text)?.filter(|p| p.1 >= SAME_RULE && !contradicts(&p.0.text, &text))
        {
            bail!("already a rule: {}", same.id);
        }
        if !exists {
            n.props.set_text("type", Kind::Rule.as_str());
            n.props.set_text("title", "Rules");
        }
        let id = index.next_id(Kind::Rule)?;
        let section = n.section(group).unwrap_or_default();
        let line = format!("- {id}: {text}");
        n.set_section(group, &if section.is_empty() { line } else { format!("{section}\n{line}") });
        Ok(id)
    })?;
    Ok(Written { id, what: "created".into(), notes })
}

pub fn decision(project: &Project, d: &DecisionInput) -> Result<Written> {
    Ok(write_decision(project, d, None)?.0)
}

pub(crate) fn add_decision(
    project: &Project,
    d: &DecisionInput,
    rejected: bool,
) -> Result<(Written, String, crate::project::files::NoteStamp)> {
    let (written, created) = write_decision(project, d, Some(rejected))?;
    let (rel, stamp) = created.ok_or_else(|| anyhow::anyhow!("missing created decision evidence"))?;
    Ok((written, rel, stamp))
}

type CreatedDecision = (String, crate::project::files::NoteStamp);

fn write_decision(
    project: &Project,
    d: &DecisionInput,
    auto_rejected: Option<bool>,
) -> Result<(Written, Option<CreatedDecision>)> {
    let index = Index::open(project)?;
    // (id, path, whether it is in an archive: edited there, not indexed)
    let old = match d.supersedes {
        Some(old) => match index.note_by_ref(old)? {
            Some(row) if row.kind == Kind::Decision => Some((old.to_string(), row.path, false)),
            _ => match archived_decision(project, old) {
                Some(path) => Some((old.to_string(), path, true)),
                None => bail!("no decision {old:?} to supersede (pg find lists decisions)"),
            },
        },
        None => None,
    };
    let title = d.title.map(str::to_string).unwrap_or_else(|| title_of(d.text));
    let near = nearest(&index, Kind::Decision, d.text)?;
    let fill = |n: &mut Note| {
        if let Some(c) = &d.commit {
            n.props.set_text("commit", c.clone());
        }
        n.set_section("Decision", d.text);
        if let Some(why) = d.why {
            n.set_section("Why", why);
        }
        if let Some(alt) = d.alternatives {
            n.set_section("Alternatives", alt);
        }
    };
    // the same decision written again (also when it says it replaces
    // another one): that one is updated, not a second one made
    let same_title = |path: &str| {
        std::fs::read_to_string(project.dir.join(path))
            .ok()
            .and_then(|t: String| Note::parse(&t).props.text("title").map(|x| x.eq_ignore_ascii_case(&title)))
            .unwrap_or(false)
    };
    if let Some((piece, _)) = near.as_ref().filter(|p| {
        // the same title and this close: the same decision rewritten (the
        // newer text replaces the older, even where they differ)
        old.as_ref().is_none_or(|(o, _, _)| *o != p.0.id)
            && ((p.1 >= SAME_DECISION && !contradicts(&p.0.text, d.text))
                || (p.1 >= SAME_TITLED_DECISION && same_title(&p.0.path)))
    }) {
        if auto_rejected.is_some() {
            bail!("already a decision: {}", piece.id);
        }
        update_note(project, &piece.path, |n, _, _| {
            fill(n);
            if let Some((o, _, _)) = &old {
                n.props.set_text("supersedes", o.clone());
            }
            Ok(())
        })?;
        let mut notes = Vec::new();
        if let Some((o, path, archived)) = &old {
            supersede(project, path, *archived, &piece.id)?;
            notes.push(format!("{o} is now superseded by {}", piece.id));
        }
        return Ok((
            Written { id: piece.id.clone(), what: "updated: the same decision as before".into(), notes },
            None,
        ));
    }
    let mut notes = Vec::new();
    if old.is_none()
        && let Some((piece, _)) = near.as_ref().filter(|p| p.1 >= NEARLY_SAME && !contradicts(&p.0.text, d.text))
    {
        notes.push(format!(
            "nearly the same as {} ({}): if this one replaces it: pg write --decision \"...\" --supersedes {}",
            piece.id,
            one_line(&piece.text, 70),
            piece.id
        ));
    }
    if old.is_none()
        && let Some((piece, _)) = near.as_ref().filter(|p| p.1 >= SAME_SUBJECT && contradicts(&p.0.text, d.text))
    {
        notes.push(format!(
            "may contradict {} ({}); if this one replaces it: pg write --decision \"...\" --supersedes {}",
            piece.id,
            one_line(&piece.text, 70),
            piece.id
        ));
    }
    let rel = free_path(project, "decisions", &title);
    let new_note = |n: &mut Note, _exists: bool, index: &Index| {
        if let Some(rejected) = auto_rejected {
            if let Some((same, _)) = nearest(index, Kind::Decision, d.text)?.filter(|p| {
                (p.1 >= SAME_DECISION && !contradicts(&p.0.text, d.text))
                    || (p.1 >= SAME_TITLED_DECISION && same_title(&p.0.path))
            }) {
                bail!("already a decision: {}", same.id);
            }
            n.props.set_text("from", "the user");
            n.props.set_text("by", "pg");
            if rejected {
                n.props.set_text("rejected", "true");
            }
        }
        n.props.set_text("type", Kind::Decision.as_str());
        n.props.set_text("title", title.clone());
        n.props.set_text("status", "active");
        n.props.set_text("date", date(now()));
        if let Some((old, _, _)) = &old {
            n.props.set_text("supersedes", old.clone());
        }
        fill(n);
        Ok(())
    };
    let (id, created) = if auto_rejected.is_some() {
        let (id, (), rendered) = crate::index::update_note_checked(project, &rel, None, new_note)?;
        let stamp = crate::project::files::NoteStamp::rendered(&id, rendered.as_bytes());
        (id, Some((rel, stamp)))
    } else {
        (update_note(project, &rel, new_note)?.0, None)
    };
    if let Some((old, path, archived)) = old {
        supersede(project, &path, archived, &id)?;
        crate::decide::observe_superseded(project, &old);
        notes.push(if archived {
            format!("{old} (in {path}) is now superseded by {id}")
        } else {
            format!("{old} is now superseded by {id}")
        });
    }
    Ok((Written { id, what: "created".into(), notes }, created))
}

/// A decision marked superseded by another; one in an archive is changed
/// where it is, not indexed (search leaves the archives out).
fn supersede(project: &Project, path: &str, archived: bool, by: &str) -> Result<()> {
    let mark = |n: &mut Note| {
        n.props.set_text("status", "superseded");
        n.props.set_text("superseded_by", by.to_string());
        n.props.set_text("until", date(now()));
    };
    if archived {
        let _lock = crate::project::files::WriteLock::take(&project.meta_dir())?;
        let file = project.dir.join(path);
        let mut n = Note::parse(&crate::project::files::read_text(&file)?);
        mark(&mut n);
        return crate::project::files::write_atomic(&file, n.render().as_bytes());
    }
    update_note(project, path, |n, _, _| {
        mark(n);
        Ok(())
    })?;
    Ok(())
}

/// A decision taken out of memory (`.archive/`, or the autonomous mode's
/// `<project>-archive/`), found by its id: its path.
fn archived_decision(project: &Project, id: &str) -> Option<String> {
    let mut stack: Vec<std::path::PathBuf> = [crate::cli::rm::ARCHIVE.to_string(), format!("{}-archive", project.name)]
        .iter()
        .map(|d| project.dir.join(d))
        .filter(|d| d.is_dir())
        .collect();
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).ok()?.flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "md")
                && let Ok(text) = crate::project::files::read_text(&path)
            {
                let n = Note::parse(&text);
                if n.id() == Some(id) && n.kind() == Kind::Decision {
                    return Some(project.rel(&path));
                }
            }
        }
    }
    None
}

pub fn error(project: &Project, e: &ErrorInput) -> Result<Written> {
    let signature = signature::normalize(e.line);
    if signature.is_empty() {
        bail!("give the error line: pg write --error \"<the error as printed>\" --cause \"...\" --fix \"...\"");
    }
    let index = Index::open(project)?;
    let exact = same_signature(&index, &signature)?;
    // Exact repeats already have their target. Avoid re-encoding every
    // error unless the user explicitly asked for the nearest explanation.
    let near = if exact.is_none() || std::env::var_os("PG_EXPLAIN").is_some() {
        nearest(&index, Kind::Error, &signature::message(&signature))?
    } else {
        None
    };
    let same = match exact {
        Some(path) => Some(path),
        // pg's own drafts are one a thing, by their line: "flaky test: TestA"
        // and "... TestB" are close in words, not the same
        None if e.draft => None,
        None => near.as_ref().filter(|p| p.1 >= SAME_ERROR).map(|p| p.0.path.clone()),
    };
    let today = date(now());
    let merge_files = |n: &mut Note| {
        let mut files = n.props.list("files");
        for f in &e.files {
            if !files.contains(f) {
                files.push(f.clone());
            }
        }
        if !files.is_empty() {
            n.props.set("files", Value::List(files));
        }
        let mut symbols = n.props.list("symbols");
        for s in &e.symbols {
            if !symbols.contains(s) {
                symbols.push(s.clone());
            }
        }
        if !symbols.is_empty() {
            n.props.set("symbols", Value::List(symbols));
        }
    };
    let fill = |n: &mut Note| {
        if let Some(c) = &e.commit {
            n.props.set_text("commit", c.clone());
        }
        if let Some(c) = &e.code_state {
            n.props.set_text("code_state", c.clone());
        }
        if let Some(c) = e.cause {
            n.set_section("Cause", c);
        }
        if let Some(f) = e.fix {
            n.set_section("Fix", f);
        }
    };
    if let Some(path) = same {
        let (id, (seen, promote, confirmed)) = update_note(project, &path, |n, _, index| {
            // a draft pg wrote (cli/act.rs), now with its cause: kept as a record
            let confirmed =
                n.props.text("status") == Some("draft") && !e.draft && (e.cause.is_some() || e.fix.is_some());
            if confirmed {
                n.props.set_text("status", "active");
                n.props.set_text("last_seen", today.clone());
                merge_files(n);
                if e.cause.is_none() {
                    n.set_section("Cause", "(not said)");
                }
                fill(n);
                return Ok((0, None, true));
            }
            let seen = n.props.text("seen").and_then(|s| s.parse::<i64>().ok()).unwrap_or(1).saturating_add(1);
            n.props.set_text("seen", seen.to_string());
            n.props.set_text("last_seen", today.clone());
            merge_files(n);
            fill(n);
            let promote = promotion(index, n, &project.name)?;
            if promote.is_some() {
                n.props.set_text("proposed_as_skill", today.clone());
            }
            Ok((seen, promote, false))
        })?;
        if confirmed {
            return Ok(Written { id, what: "confirmed: the draft is a record now".into(), notes: Vec::new() });
        }
        return Ok(Written {
            id,
            what: format!("updated: the same error, seen {seen} times"),
            notes: promote.into_iter().collect(),
        });
    }
    let related = near.filter(|p| p.1 >= RELATED_ERROR).map(|p| p.0.id);
    let title = one_line(&signature, 80);
    let rel = free_path(project, "errors", &title);
    let (id, _) = update_note(project, &rel, |n, _, _| {
        n.props.set_text("type", Kind::Error.as_str());
        n.props.set_text("title", title.clone());
        n.props.set_text("signature", signature.clone());
        merge_files(n);
        n.props.set_text("seen", "1");
        n.props.set_text("last_seen", today.clone());
        n.props.set_text("status", "active");
        if let Some(r) = &related {
            n.props.set("related", Value::List(vec![r.clone()]));
        }
        n.set_section("Symptom", e.line.trim());
        fill(n);
        Ok(())
    })?;
    let mut notes: Vec<String> = related.iter().map(|r| format!("similar to {r}; linked")).collect();
    if related.is_some() {
        // with the errors it is linked to, it may now be seen often enough
        let (_, promote) = update_note(project, &rel, |n, _, index| {
            let promote = promotion(index, n, &project.name)?;
            if promote.is_some() {
                n.props.set_text("proposed_as_skill", today.clone());
            }
            Ok(promote)
        })?;
        notes.extend(promote);
    }
    Ok(Written { id, what: "created".into(), notes })
}

/// The error note an error line is about: the same signature, else the
/// closest error at least as close as `write --error` links them. Its path.
pub fn known_error(index: &Index, line: &str) -> Result<Option<String>> {
    let signature = signature::normalize(line);
    if let Some(path) = same_signature(index, &signature)? {
        return Ok(Some(path));
    }
    // a line that is only a frame ("thread 'x' panicked at a.rs:9:5:",
    // "Traceback (most recent call last):") says nothing to compare
    if content_words(&signature::message(&signature)) < 2 {
        return Ok(None);
    }
    let message = signature::message(&signature);
    let near = nearest(index, Kind::Error, &message)?;
    // close in meaning is not enough to say "known": the two share a word
    // of their own ("unused import `std::io::Write`" is not "failed printing
    // to stdout", however close the model finds them; "write /dev/stdout:
    // broken pipe" is)
    let mine = own_words(&message);
    Ok(near
        .filter(|p| p.1 >= RELATED_ERROR)
        .filter(|p| own_words(&what_it_says(Kind::Error, &p.0.text)).iter().any(|w| mine.contains(w)))
        .map(|p| p.0.path))
}

/// The words of an error message, paths and names split into theirs, but
/// not the words every error has, numbers or file kinds.
fn own_words(message: &str) -> Vec<String> {
    const KINDS: &[&str] = &["rs", "go", "py", "js", "ts", "java", "cs", "cpp", "rb", "os", "src", "lib", "library"];
    words(message)
        .into_iter()
        .filter(|w| w.len() > 1 && !w.chars().all(|c| c.is_ascii_digit()))
        .filter(|w| !FRAME.contains(&w.as_str()) && !KINDS.contains(&w.as_str()))
        .collect()
}

/// Whether an error line says what went wrong (not only where: "thread
/// 'x' panicked at a.rs:9:5:" has its message on the next line).
pub fn says_something(line: &str) -> bool {
    content_words(&signature::message(&signature::normalize(line))) >= 2
}

/// The words of an error line that say what went wrong: not the words
/// every error of its kind has, not names in quotes, paths or numbers.
fn content_words(message: &str) -> usize {
    message
        .split_whitespace()
        .filter(|w| !(w.starts_with('\'') || w.starts_with('"') || w.starts_with('`')))
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|w| w.len() > 1 && !w.chars().all(|c| c.is_ascii_digit()) && !FRAME.contains(&w.as_str()))
        .filter(|w| !w.contains(['/', '\\', ':']))
        .count()
}

/// The words every error of its kind has.
const FRAME: &[&str] = &[
    "thread",
    "panicked",
    "at",
    "error",
    "errors",
    "exception",
    "traceback",
    "most",
    "recent",
    "call",
    "last",
    "fatal",
    "uncaught",
    "failed",
    "failure",
    "fail",
    "test",
    "tests",
    "in",
    "the",
    "of",
    "a",
    "an",
    "on",
    "main",
    "caused",
    "by",
    "warning",
    "note",
    "stack",
    "backtrace",
    "line",
    "file",
    "mod",
];

/// The error note with this signature, or with the same message (the
/// signature without where it happened: the same error in another file or
/// written as "catalog_test.go:8: ..." once and "'...'" another time).
fn same_signature(index: &Index, signature: &str) -> Result<Option<String>> {
    if let Some(row) = index.error_with_signature(signature)? {
        return Ok(Some(row.path));
    }
    let message = signature::message(signature);
    if message.split_whitespace().count() < 2 {
        return Ok(None); // too little to be sure
    }
    for n in index.notes_of(Kind::Error)? {
        let Some(theirs) = n.props["signature"].as_str() else { continue };
        let theirs = theirs.trim_matches(|c| c == '\'' || c == '"' || c == '`');
        if signature::message(&signature::normalize(theirs)) == message {
            return Ok(Some(n.path));
        }
    }
    Ok(None)
}

/// "e45 and the errors linked to it were seen 3 times: a lesson worth a
/// skill?" once, when an error and the errors linked to it cross the line.
/// pg counts; what the lesson is, the agent says.
fn promotion(index: &Index, n: &Note, project: &str) -> Result<Option<String>> {
    let Some(id) = n.id() else { return Ok(None) };
    if n.props.text("proposed_as_skill").is_some() {
        return Ok(None);
    }
    let mine = n.props.list("related");
    let mut seen = n.props.text("seen").and_then(|s| s.parse::<i64>().ok()).unwrap_or(1);
    for other in index.notes_of(Kind::Error)? {
        let (other, props) = (other.id, other.props);
        let linked = props["related"].as_array().is_some_and(|l| l.iter().any(|v| v.as_str() == Some(id)));
        if other == id || !(linked || mine.contains(&other)) {
            continue;
        }
        seen = seen.saturating_add(props["seen"].as_str().and_then(|s| s.parse::<i64>().ok()).unwrap_or(1));
    }
    if seen < PROMOTE_SEEN {
        return Ok(None);
    }
    Ok(Some(format!(
        "{id} and the errors linked to it were seen {seen} times: a lesson worth a skill? pg write {project}-skills/<topic>/<name> \"when it happens, the fix, the trap\""
    )))
}

/// The `n` pieces of a kind closest in meaning to `text`, closest first,
/// with their similarity (the autonomous mode's candidates).
pub fn near(index: &Index, kind: Kind, text: &str, n: usize) -> Result<Vec<(Piece, f32)>> {
    let enc = embed::encoder();
    let v = enc.encode(text);
    let mine = words(text);
    let mut all: Vec<(Piece, f32)> = index
        .pieces_of(kind)?
        .into_iter()
        .map(|p| {
            let plain = what_it_says(kind, &p.text);
            let s = embed::similarity(&v, &enc.encode(&plain)).max(overlap(&mine, &words(&plain)));
            (p, s)
        })
        .collect();
    all.sort_by(|a, b| b.1.total_cmp(&a.1));
    all.truncate(n);
    Ok(all)
}

/// The plain text of a record: a decision's Decision section, a rule's line.
pub fn plain(kind: Kind, text: &str) -> String {
    what_it_says(kind, text)
}

/// A record replaced by another one written after it (the autonomous
/// mode found it): a decision gets status superseded, its end and its
/// successor; a rule's line moves to rules-replaced.md. Undone by
/// `unretire`. Returns what to say.
pub fn retire(project: &Project, old: &str, new: &str) -> Result<String> {
    let index = Index::open(project)?;
    let Some(row) = index.note_by_ref(old)? else { bail!("no record {old:?}") };
    if row.kind == Kind::Decision {
        update_note(project, &row.path, |n, _, _| {
            n.props.set_text("status", "superseded");
            n.props.set_text("superseded_by", new.to_string());
            n.props.set_text("until", date(now()));
            Ok(())
        })?;
        if let Some(r) = index.note_by_ref(new)? {
            update_note(project, &r.path, |n, _, _| {
                n.props.set_text("supersedes", old.to_string());
                Ok(())
            })?;
        }
        return Ok(format!("{old} is now superseded by {new}"));
    }
    if row.path != RULES_FILE {
        bail!("{old} is neither a decision nor a rule");
    }
    let mut gone = String::new();
    update_note(project, RULES_FILE, |n, _, _| {
        let lines: Vec<String> = n
            .body
            .lines()
            .filter(|l| match rule_line(l) {
                Some((rid, t)) if rid == old => {
                    gone = t.to_string();
                    false
                }
                _ => true,
            })
            .map(str::to_string)
            .collect();
        n.body = lines.join(
            "
",
        );
        Ok(())
    })?;
    if gone.is_empty() {
        bail!("no rule {old:?} in force");
    }
    update_note(project, RULES_REPLACED_FILE, |n, exists, _| {
        if !exists {
            n.props.set_text("type", Kind::Rule.as_str());
            n.props.set_text("title", "Rules replaced");
            n.props.set_text("status", "superseded");
        }
        let section = n.section(DEFAULT_GROUP).unwrap_or_default();
        let line = format!("- {old}: {gone} (until {}, replaced by {new})", date(now()));
        n.set_section(
            DEFAULT_GROUP,
            &if section.is_empty() {
                line
            } else {
                format!(
                    "{section}
{line}"
                )
            },
        );
        Ok(())
    })?;
    Ok(format!("{old} is now replaced by {new}"))
}

/// `retire` taken back: the decision in force again, or the rule's line
/// back in rules.md (in General).
pub fn unretire(project: &Project, old: &str) -> Result<String> {
    let index = Index::open(project)?;
    if let Some(row) = index.note_by_ref(old)?
        && row.kind == Kind::Decision
    {
        update_note(project, &row.path, |n, exists, _| {
            if !exists || n.id() != Some(old) {
                bail!("{old} is no longer at {}", row.path);
            }
            n.props.set_text("status", "active");
            n.props.remove("superseded_by");
            n.props.remove("until");
            Ok(())
        })?;
        return Ok(format!("{old} is in force again"));
    }
    let mut text = String::new();
    update_note(project, RULES_REPLACED_FILE, |n, exists, _| {
        if !exists {
            bail!("{old} is not among the replaced rules");
        }
        let lines: Vec<String> = n
            .body
            .lines()
            .filter(|l| match rule_line(l) {
                Some((rid, t)) if rid == old => {
                    text = t.rsplit_once(" (until ").map_or(t, |(x, _)| x).to_string();
                    false
                }
                _ => true,
            })
            .map(str::to_string)
            .collect();
        if text.is_empty() {
            bail!("{old} is not among the replaced rules");
        }
        n.body = lines.join("\n");
        Ok(())
    })?;
    update_note(project, RULES_FILE, |n, _, _| {
        let section = n.section(DEFAULT_GROUP).unwrap_or_default();
        let line = format!("- {old}: {text}");
        n.set_section(
            DEFAULT_GROUP,
            &if section.is_empty() {
                line
            } else {
                format!(
                    "{section}
{line}"
                )
            },
        );
        Ok(())
    })?;
    Ok(format!("{old} is in force again"))
}

/// The piece of a kind closest in meaning to `text`, with its similarity.
fn nearest(index: &Index, kind: Kind, text: &str) -> Result<Option<(Piece, f32)>> {
    // the index's vectors also carry the note's title and section; compare
    // plain text with plain text, by meaning and by the words they share
    let enc = embed::encoder();
    let v = enc.encode(text);
    let mine = words(text);
    let best = index
        .pieces_of(kind)?
        .into_iter()
        .map(|p| {
            let plain = what_it_says(kind, &p.text);
            let s = embed::similarity(&v, &enc.encode(&plain)).max(overlap(&mine, &words(&plain)));
            (p, s)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1));
    if std::env::var_os("PG_EXPLAIN").is_some()
        && let Some((p, s)) = &best
    {
        eprintln!("explain: nearest {} {} at {s:.3}", kind.as_str(), p.id);
    }
    Ok(best)
}

/// The part of a record that says what it is: a decision's decision, an
/// error's signature, a rule's text.
fn what_it_says(kind: Kind, text: &str) -> String {
    let note = Note::parse(text);
    let section = match kind {
        Kind::Decision => note.section("Decision"),
        Kind::Error => note.section("Symptom").map(|s| signature::message(&signature::normalize(&s))),
        _ => None,
    };
    section.unwrap_or_else(|| text.lines().filter(|l| !l.trim_start().starts_with('#')).collect::<Vec<_>>().join(" "))
}

/// A text's words: lower case, accents off (kuruş = kurus).
pub(crate) fn words(text: &str) -> Vec<String> {
    use unicode_normalization::UnicodeNormalization;
    let folded: String = text
        .to_lowercase()
        .replace('ı', "i")
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect();
    let mut w: Vec<String> =
        folded.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect();
    w.sort();
    w.dedup();
    w
}

/// Shared words over all words of the two (Jaccard).
fn overlap(a: &[String], b: &[String]) -> f32 {
    let shared = a.iter().filter(|w| b.contains(w)).count();
    let all = a.len() + b.len() - shared;
    if all == 0 { 0.0 } else { shared as f32 / all as f32 }
}

/// Two texts on the same subject that seem to say different things: other
/// numbers, or one says no where the other does not.
pub(crate) fn contradicts(a: &str, b: &str) -> bool {
    let numbers = |s: &str| -> Vec<String> {
        let mut n: Vec<String> =
            s.split(|c: char| !c.is_ascii_digit()).filter(|w| !w.is_empty()).map(str::to_string).collect();
        n.sort();
        n.dedup();
        n
    };
    let (na, nb) = (numbers(a), numbers(b));
    if !na.is_empty() && !nb.is_empty() && na != nb {
        return true;
    }
    let negative = |s: &str| {
        const NO: &[&str] =
            &["not", "never", "no", "don't", "dont", "without", "değil", "asla", "yok", "hiçbir", "olmadan"];
        s.split(|c: char| !c.is_alphanumeric() && c != '\'').any(|w| NO.contains(&w))
    };
    // A pair of opposite settings is stronger evidence than just
    // a different word. Don't infer a direction for text naming both.
    let directions = |text: &str| {
        let words: Vec<_> = text.split(|c: char| !c.is_alphanumeric()).collect();
        [
            ("enable", "disable"),
            ("enabled", "disabled"),
            ("allow", "deny"),
            ("allowed", "forbidden"),
            ("true", "false"),
            ("açık", "kapalı"),
            ("zorunlu", "yasak"),
        ]
        .map(|(yes, no)| i8::from(words.contains(&yes)) - i8::from(words.contains(&no)))
    };
    let (left, right) = (a.to_lowercase(), b.to_lowercase());
    negative(&left) != negative(&right) || directions(&left).into_iter().zip(directions(&right)).any(|(x, y)| x * y < 0)
}

/// A short title: the first sentence, cut at a word near 60 characters.
fn title_of(text: &str) -> String {
    let first = sentences(text).map(str::trim).find(|s| !s.is_empty()).unwrap_or("");
    if first.chars().count() <= 60 {
        return first.to_string();
    }
    let mut out = String::new();
    for w in first.split_whitespace() {
        if out.chars().count() + w.chars().count() > 60 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// The sentences of a text: each ends at ';', a line's end, or '.', '!',
/// '?' before a space or the end. A dot inside a word or number (3.0,
/// state.db, v0.2.7) does not end one, nor one after a number with a
/// lower-case word next ("Tema 2. tur": an ordinal).
fn sentences(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut chars = rest.char_indices().peekable();
        let mut prev = ' ';
        while let Some((i, c)) = chars.next() {
            let next = chars.peek().map(|(_, n)| *n);
            let ordinal = c == '.'
                && prev.is_ascii_digit()
                && rest[i + 1..].trim_start().chars().next().is_some_and(char::is_lowercase);
            prev = c;
            let ends = matches!(c, ';' | '\n')
                || (matches!(c, '.' | '!' | '?') && next.is_none_or(char::is_whitespace) && !ordinal);
            if ends {
                let (s, after) = (&rest[..i], &rest[i + c.len_utf8()..]);
                rest = after;
                return Some(s);
            }
        }
        Some(std::mem::take(&mut rest))
    })
}

/// A file for a new record in `folder`, named after its title and not
/// taken yet.
fn free_path(project: &Project, folder: &str, title: &str) -> String {
    let slug = crate::project::names::slug(title);
    // without the signature's marks (<n>, <hex>, <id>)
    let name: Vec<&str> = slug.split('-').filter(|w| !matches!(*w, "n" | "hex" | "id")).take(6).collect();
    let base = if name.is_empty() { "record".to_string() } else { name.join("-") };
    let mut rel = format!("{folder}/{base}.md");
    let mut n = 2;
    while project.dir.join(&rel).exists() {
        rel = format!("{folder}/{base}-{n}.md");
        n += 1;
    }
    rel
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/record/mod.rs"]
mod tests;
