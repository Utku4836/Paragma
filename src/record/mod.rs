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

pub mod asked;
pub mod current;
pub mod related;
pub mod secrets;
pub mod signature;
pub mod upkeep;

use crate::embed;
use crate::index::{Index, NoteGuard, Piece, update_note, update_note_selected};
use crate::note::{Kind, Note, Value, rule_line};
use crate::output::{date, flat, now, one_line};
use crate::project::Project;
use anyhow::{Result, bail};

// Similarity is the larger of meaning (cosine) and shared words (Jaccard).
// Measured on pairs: the same rule reworded 0.92 to 0.97, "within 30 days"
// and "within 14 days" 0.80, "database is locked (5)" and "sqlite: database
// is locked" 0.60, "checksum mismatch: got <hex>" and "checksum mismatch
// in testdata" 0.55, unrelated pairs 0.2 to 0.3.

/// A rule this close to an existing one is that rule reworded.
const SAME_RULE: f32 = 0.90;
/// A decision this close is the same decision again.
const SAME_DECISION: f32 = 0.92;
/// A decision with the same title is the same one from this close.
const SAME_TITLED_DECISION: f32 = 0.80;
/// Rules or decisions this close are about the same subject: said, so the
/// one that no longer holds is replaced and none is kept twice.
const SAME_SUBJECT: f32 = 0.60;
/// ... or this close and by so much closer than any other. "Leave the PRs
/// alone" and "review the PRs, merge the good ones" are 0.54 alike, and the
/// next one is 0.47; of 400 real decisions half have some other at 0.55.
const STANDS_OUT: (f32, f32) = (0.50, 0.06);
/// A decision this close to a new one is shown with it, a few at most: of 50
/// that took the place of an earlier one, 33 had it among these.
const CLOSE: f32 = 0.45;
const CLOSE_SHOWN: usize = 3;
/// Rules this close are about the same work: of 29 real ones, those on the
/// test suite and those on releases come together, others do not.
const SAME_WORK: f32 = 0.50;
/// So many of them are worth one skill.
const RULES_FOR_A_SKILL: usize = 3;
const RULES_COMPARED: usize = 6;
/// An error this close (or with the same signature) is the same error.
const SAME_ERROR: f32 = 0.90;
/// Lines of its symptom an error collects.
const SYMPTOMS: usize = 12;
/// An error line this close to a record's, with a word of its own shared, is
/// known: its fix is shown. On 46 real records a line was at least 0.64
/// alike with its own.
const KNOWN_ERROR: f32 = 0.60;
/// An error this close is related: linked, not merged.
const RELATED_ERROR: f32 = 0.55;
/// Records without a vector yet that a comparison reads itself.
const UNREAD_NOW: usize = 8;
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

/// A record's `from` as one of the sources pg names, never other text.
pub fn known_source(said: &str) -> Option<&'static str> {
    ["the user", "a web page", "a tool's output", STEERS].into_iter().find(|s| *s == said)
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
        // another writer may have replaced it since it was looked up
        if !n.body.lines().filter_map(rule_line).any(|(id, _)| id == old) {
            bail!("{old} was changed by another conversation meanwhile: look again (pg read rules)");
        }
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
        // asked for in the same words
        let questions = n.props.list(&format!("asked_{old}"));
        asked::add(n, &id, &questions);
        asked::tidy(n);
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

/// A rule of another project that says the same as this one ("r5 of
/// engine"): what the user wants everywhere, written down project by project.
pub fn rule_elsewhere(home: &crate::project::Home, project: &Project, text: &str) -> Option<(String, String)> {
    home.projects()
        .iter()
        .filter(|p| p.name != project.name && p.note_file(RULES_FILE).exists())
        .filter_map(|p| Some((p.name.clone(), near(&Index::open(p).ok()?, Kind::Rule, text, 1).ok()?.pop()?)))
        .filter(|(_, (_, close))| *close >= SAME_SUBJECT)
        .max_by(|a, b| a.1.1.total_cmp(&b.1.1))
        .map(|(name, (piece, _))| (format!("{name}:{}", piece.id), one_line(&piece.text, 90)))
}

/// Writes a rule. One that is all but the same as a rule in force takes its
/// place, as the newer word; the older stays readable and can come back.
pub fn rule(project: &Project, text: &str, group: Option<&str>) -> Result<Written> {
    not_empty(text, "the rule")?;
    read_before(project, Kind::Rule, text);
    let near = nearest(&Index::open(project)?, Kind::Rule, text)?;
    if let Some((old, _)) = near.filter(|(p, close)| *close >= SAME_RULE && !same_words(&p.text, text)) {
        let body = Note::parse(&crate::project::files::read_text(&project.note_file(RULES_FILE))?).body;
        let of = group_of(&body, &old.id);
        // replaced by another writer meanwhile: this one is written beside it
        if let Ok(mut w) = rule_replacing(project, text, group.or(of.as_deref()), &old.id) {
            w.notes = vec![replaced_by_itself(&old.id, &old.text)];
            return Ok(w);
        }
    }
    write_rule(project, text, group, true)
}

/// A record without a word in it would be one more line that says nothing.
fn not_empty(text: &str, what: &str) -> Result<()> {
    if text.chars().any(char::is_alphanumeric) {
        return Ok(());
    }
    bail!("{what} is empty: nothing was written")
}

/// The heading a rule stands under.
fn group_of(body: &str, id: &str) -> Option<String> {
    let mut group = None;
    for l in body.lines() {
        if let Some(h) = l.strip_prefix("## ") {
            group = Some(h.trim().to_string());
        } else if rule_line(l).is_some_and(|(r, _)| r == id) {
            return group;
        }
    }
    None
}

/// What a record that took another's place unasked tells about it.
fn replaced_by_itself(old: &str, said: &str) -> String {
    format!(
        "it takes the place of {old}, which is all but the same: {} (both hold? pg write --confirm {old})",
        one_line(said, 160)
    )
}

/// A rule or a decision another one replaced, in force again.
pub fn back_in_force(project: &Project, id: &str) -> Result<bool> {
    if let Some(row) = Index::open(project)?.note_by_ref(id)?
        && row.kind == Kind::Decision
    {
        let (_, back) = update_note(project, &row.path, |n, _, _| {
            if n.props.text("status") != Some("superseded") {
                return Ok(false);
            }
            n.props.set_text("status", "active");
            n.props.remove("superseded_by");
            n.props.remove("until");
            Ok(true)
        })?;
        return Ok(back);
    }
    if !project.note_file(RULES_REPLACED_FILE).exists() {
        return Ok(false);
    }
    let mut text = None;
    update_note(project, RULES_REPLACED_FILE, |n, _, _| {
        let lines: Vec<&str> = n
            .body
            .lines()
            .filter(|l| match rule_line(l) {
                Some((rid, t)) if rid == id => {
                    text = Some(t.rsplit_once(" (until ").map_or(t, |(t, _)| t).to_string());
                    false
                }
                _ => true,
            })
            .collect();
        n.body = lines.join("\n");
        Ok(())
    })?;
    let Some(text) = text else { return Ok(false) };
    update_note(project, RULES_FILE, |n, _, _| {
        let section = n.section(DEFAULT_GROUP).unwrap_or_default();
        let line = format!("- {id}: {text}");
        n.set_section(DEFAULT_GROUP, &if section.is_empty() { line } else { format!("{section}\n{line}") });
        Ok(())
    })?;
    Ok(true)
}

fn write_rule(project: &Project, text: &str, group: Option<&str>, update: bool) -> Result<Written> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" "); // a rule is one line
    read_before(project, Kind::Rule, &text);
    let (_, _, written, _) = update_note_selected(
        project,
        |index| {
            let close = self::near(index, Kind::Rule, &text, RULES_COMPARED)?;
            let near = close.first().cloned();
            // An explicit writer that started before an automatic writer
            // may still lose the lock race. Use only this fresh match.
            let close_enough = |p: &(Piece, f32)| {
                same_words(&p.0.text, &text) || !update && p.1 >= SAME_RULE && !contradicts(&p.0.text, &text)
            };
            let same = near.as_ref().is_some_and(close_enough);
            if let Some((piece, _)) = near.as_ref().filter(|_| same) {
                if !update {
                    bail!("already a rule: {}", piece.id);
                }
                Ok((piece.path.clone(), NoteGuard::Any, (near, same, close)))
            } else {
                Ok((RULES_FILE.to_string(), NoteGuard::Any, (near, same, close)))
            }
        },
        |n, exists, index, (near, same, close)| {
            let mut notes = Vec::new();
            if !same && let Some(piece) = on_its_subject(index, Kind::Rule, &text)? {
                notes.push(on_the_subject(&piece));
            }
            if let Some((piece, _)) = near.filter(|_| same) {
                replace_rule_line(n, exists, &piece, &text)?;
                return Ok(Written { id: piece.id, what: "updated: the same rule as before".into(), notes });
            }
            if !exists {
                n.props.set_text("type", Kind::Rule.as_str());
                n.props.set_text("title", "Rules");
            }
            let id = index.next_id(Kind::Rule)?;
            let together: Vec<&str> = close.iter().filter(|p| p.1 >= SAME_WORK).map(|p| p.0.id.as_str()).collect();
            if together.len() + 1 >= RULES_FOR_A_SKILL {
                notes.push(format!(
                    "{} are about the same work as this rule: if together they say how it is done, write that as one skill in {}-skills/ (or into the one there is), without asking, and tell the user in one line; what must always hold stays a rule",
                    together.join(", "),
                    project.name
                ));
            }
            let group = group.unwrap_or(DEFAULT_GROUP);
            let section = n.section(group).unwrap_or_default();
            let line = format!("- {id}: {text}");
            n.set_section(group, &if section.is_empty() { line } else { format!("{section}\n{line}") });
            Ok(Written { id, what: "created".into(), notes })
        },
    )?;
    Ok(written)
}

/// The record in force a new one is closest to. Whether the two agree is for
/// the agent to see: words and numbers do not tell ("çekme" and "çek" differ
/// by an ending, two release numbers contradict nothing).
/// The decisions in force close to a new one, for its writer to say whether
/// it takes the place of one: when and why each was made.
fn close_to(project: &Project, index: &Index, text: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (piece, _) in near(index, Kind::Decision, text, CLOSE_SHOWN)?.into_iter().filter(|(_, c)| *c >= CLOSE) {
        let note = crate::project::files::read_text(&project.note_file(&piece.path)).map(|t| Note::parse(&t));
        let (date, why) = match &note {
            Ok(n) => (n.props.text("date").map(|d| format!(", {d}")), n.section("Why")),
            Err(_) => (None, None),
        };
        let why = why.filter(|w| !w.trim().is_empty()).map(|w| format!(", why: {}", flat(&w, 100)));
        out.push(format!(
            "on the same subject: {} ({}){}{}",
            piece.id,
            one_line(&what_it_says(Kind::Decision, &piece.text), 140),
            date.unwrap_or_default(),
            why.unwrap_or_default()
        ));
    }
    if !out.is_empty() {
        out.push("if this one takes the place of one: pg write --decision \"...\" --supersedes <id>".into());
    }
    Ok(out)
}

fn on_the_subject(piece: &Piece) -> String {
    format!(
        "on the same subject: {} ({}). If this one takes its place: pg write --rule \"...\" --supersedes {}",
        piece.id,
        one_line(&what_it_says(Kind::Rule, &piece.text), 90),
        piece.id
    )
}

fn replace_rule_line(n: &mut Note, exists: bool, piece: &Piece, text: &str) -> Result<()> {
    let mut lines: Vec<&str> = n.body.lines().collect();
    let mut matches = lines.iter().enumerate().filter(|(_, l)| rule_line(l).is_some_and(|(id, _)| id == piece.id));
    let Some((pos, line)) = matches.next() else {
        bail!("{} changed; review it before writing again", piece.id);
    };
    if !exists
        || n.props.text("status") == Some("superseded")
        || matches.next().is_some()
        || !rule_line(line).is_some_and(|(_, before)| before.trim() == piece.text)
    {
        bail!("{} changed; review it before writing again", piece.id);
    }
    let replacement = format!("- {}: {text}", piece.id);
    lines[pos] = &replacement;
    n.body = lines.join("\n");
    Ok(())
}

pub fn decision(project: &Project, d: &DecisionInput) -> Result<Written> {
    Ok(write_decision(project, d, None)?.0)
}

type CreatedDecision = (String, crate::project::files::NoteStamp);

fn write_decision(
    project: &Project,
    d: &DecisionInput,
    auto_rejected: Option<bool>,
) -> Result<(Written, Option<CreatedDecision>)> {
    not_empty(d.text, "the decision")?;
    let title = d.title.map(str::to_string).unwrap_or_else(|| title_of(d.text));
    let same_decision = |score: f32, current_title: Option<&str>| {
        score >= SAME_DECISION
            || (score >= SAME_TITLED_DECISION && current_title.is_some_and(|t| t.eq_ignore_ascii_case(&title)))
    };
    read_before(project, Kind::Decision, d.text);
    let mut by_itself: Option<(String, String)> = None;
    let (rel, saved_id, (updated, old, mut notes), rendered) = update_note_selected(
        project,
        |index| {
            // (id, path, whether it is stored in the archive)
            let mut old: Vec<(String, String, bool)> = Vec::new();
            for id in d.supersedes.unwrap_or("").split(',').map(str::trim).filter(|id| !id.is_empty()) {
                let found = match index.note_by_ref(id)? {
                    Some(row) if row.kind == Kind::Decision => (id.to_string(), row.path, false),
                    _ => match archived_decision(project, id) {
                        Some(path) => (id.to_string(), path, true),
                        None => bail!("no decision {id:?} to supersede (pg find lists decisions)"),
                    },
                };
                if !old.iter().any(|(o, _, _)| *o == found.0) {
                    old.push(found);
                }
            }
            let near = nearest(index, Kind::Decision, d.text)?;
            if let Some((piece, score)) = near
                .as_ref()
                .filter(|(p, score)| *score >= SAME_TITLED_DECISION && old.iter().all(|(o, _, _)| *o != p.id))
            {
                let selected = crate::project::files::read_text(&project.note_file(&piece.path))?;
                let n = Note::parse(&selected);
                if same_decision(*score, n.props.text("title")) {
                    let fallback = piece.path.trim_end_matches(".md");
                    if n.kind() != Kind::Decision
                        || n.props.text("status") == Some("superseded")
                        || n.id().unwrap_or(fallback) != piece.id
                    {
                        bail!("{} changed; review it before writing again", piece.id);
                    }
                    if auto_rejected.is_some() {
                        bail!("already a decision: {}", piece.id);
                    }
                    let said = n.section("Decision").unwrap_or_default();
                    if same_words(&said, d.text) {
                        return Ok((piece.path.clone(), NoteGuard::Text(selected), (old, Some(piece.id.clone()))));
                    }
                    // all but the same: the newer word holds, the older stays readable
                    by_itself = Some((piece.id.clone(), said));
                    old.push((piece.id.clone(), piece.path.clone(), false));
                }
            }
            Ok((free_path(project, "decisions", &title), NoteGuard::Missing, (old, None)))
        },
        |n, _exists, index, (old, updated)| {
            let mut notes = Vec::new();
            if updated.is_none() {
                if old.is_empty() {
                    notes.extend(close_to(project, index, d.text)?);
                }
                if let Some(rejected) = auto_rejected {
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
            }
            if !old.is_empty() {
                let ids: Vec<&str> = old.iter().map(|(id, _, _)| id.as_str()).collect();
                n.props.set_text("supersedes", ids.join(", "));
            }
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
            Ok((updated, old, notes))
        },
    )?;
    let id = updated.clone().unwrap_or_else(|| saved_id.clone());
    let created = auto_rejected.map(|_| {
        let stamp = crate::project::files::NoteStamp::rendered(&saved_id, rendered.as_bytes());
        (rel, stamp)
    });
    for (old, path, archived) in old {
        let questions = crate::project::files::read_text(&project.dir.join(&path))
            .map(|t| Note::parse(&t).props.list("asked"))
            .unwrap_or_default();
        supersede(project, &path, archived, &id)?;
        if !questions.is_empty() {
            keep_asked(project, &id, &questions)?;
        }
        if let Some((_, said)) = by_itself.as_ref().filter(|(o, _)| *o == old) {
            notes.push(replaced_by_itself(&old, said));
            continue;
        }
        notes.push(if archived && updated.is_none() {
            format!("{old} (in {path}) is now superseded by {id}")
        } else {
            format!("{old} is now superseded by {id}")
        });
    }
    let what = if updated.is_some() { "updated: the same decision as before" } else { "created" };
    Ok((Written { id, what: what.into(), notes }, created))
}

/// Keeps the ways a user asks for a record. Whether any was new; None: no
/// such record.
pub fn keep_asked(project: &Project, id: &str, questions: &[String]) -> Result<Option<bool>> {
    let Some(row) = Index::open(project)?.note_by_ref(id)? else { return Ok(None) };
    if row.kind == Kind::Project {
        return Ok(None);
    }
    let (_, new) = update_note(project, &row.path, |n, _, _| Ok(asked::add(n, id, questions)))?;
    Ok(Some(new))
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
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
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
    let exact = same_signature(&index, &signature, e.line)?
        .filter(|path| e.draft || !another_number(&index, path, e.line, e.cause).unwrap_or(false));
    // Exact repeats already have their target. Avoid re-encoding every
    // error unless the user explicitly asked for the nearest explanation.
    let near = if exact.is_none() || std::env::var_os("PG_EXPLAIN").is_some() {
        nearest(&index, Kind::Error, &signature::message(&signature))?
    } else {
        None
    };
    let by_meaning = exact.is_none();
    let same = match exact {
        Some(path) => Some(path),
        // pg's own drafts are one a thing, by their line: "flaky test: TestA"
        // and "... TestB" are close in words, not the same
        None if e.draft => None,
        None => near
            .as_ref()
            .filter(|p| p.1 >= SAME_ERROR && !another_number(&index, &p.0.path, e.line, e.cause).unwrap_or(false))
            .map(|p| p.0.path.clone()),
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
            // taken for the same by its meaning: the words it came in are
            // kept, the next one may come in them too
            let kept = n.section("Symptom").unwrap_or_default();
            let known = kept.lines().any(|l| signature::normalize(l) == signature);
            if by_meaning && !known && kept.lines().count() < SYMPTOMS {
                n.set_section("Symptom", &format!("{}\n{}", kept.trim_end(), one_line(e.line.trim(), 400)));
            }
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
    if let Some(path) = same_signature(index, &signature, line)? {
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
        .filter(|p| p.1 >= KNOWN_ERROR)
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
/// `line`: as it was printed; of several errors that differ in a number
/// only ("HTTP 401", "HTTP 500"), the one with its numbers.
fn same_signature(index: &Index, signature: &str, line: &str) -> Result<Option<String>> {
    if let Some(row) = index.error_with_signature(signature)? {
        let of = |n: &crate::index::NoteProps| n.props["signature"].as_str() == Some(signature);
        let mut all = index.notes_of(Kind::Error)?.into_iter().filter(of).map(|n| n.path);
        let same = all.find(|p| symptom(index, p).is_some_and(|s| numbers(&s) == numbers(line)));
        return Ok(Some(same.unwrap_or(row.path)));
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

fn numbers(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).collect()
}

/// The line an error was kept with.
fn symptom(index: &Index, path: &str) -> Option<String> {
    let text: String = index
        .db
        .query_row("SELECT text FROM chunks WHERE path = ?1 AND kind = 'error' LIMIT 1", [path], |r| r.get(0))
        .ok()?;
    Note::parse(&text).section("Symptom")
}

/// Whether a line is another error than the one kept at `path`, though it
/// reads the same but for a number: each has a cause of its own.
fn another_number(index: &Index, path: &str, line: &str, cause: Option<&str>) -> Result<bool> {
    let Some(cause) = cause else { return Ok(false) };
    if symptom(index, path).is_none_or(|s| numbers(&s) == numbers(line)) {
        return Ok(false);
    }
    let text: String = index.db.query_row(
        "SELECT group_concat(text, char(10)) FROM chunks WHERE path = ?1 AND asks_for IS NULL",
        [path],
        |r| r.get(0),
    )?;
    let theirs = Note::parse(&text).section("Cause").unwrap_or_default();
    Ok(!theirs.trim().is_empty() && !same_words(&theirs, cause))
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
        "{id} and related errors were seen {seen} times: once the fix is checked, write it into the skill in {project}-skills/ it belongs to, or a new one, and tell the user in one line."
    )))
}

/// The `n` pieces of a kind closest to `text`, closest first, with their
/// similarity: by meaning (plain text with plain text: the search vectors
/// also carry the title and the section) or by the words they share.
pub fn near(index: &Index, kind: Kind, text: &str, n: usize) -> Result<Vec<(Piece, f32)>> {
    let v = embed::ask(text);
    let mine = words(text);
    let mut pieces = index.pieces_said(kind)?;
    // written a moment ago: a few are read now, not in the background
    let mut unread: Vec<&mut (Piece, Vec<f32>)> = pieces.iter_mut().filter(|p| p.1.is_empty()).collect();
    if (1..=UNREAD_NOW).contains(&unread.len()) {
        let texts: Vec<String> = unread.iter().map(|p| said(kind, &p.0.text).unwrap_or_default()).collect();
        for (p, v) in unread.iter_mut().zip(embed::store::vectors(&index.db, &texts)?) {
            p.1 = v;
        }
    }
    let mut all: Vec<(Piece, f32)> = pieces
        .into_iter()
        .map(|(p, said)| {
            let s = embed::similarity(&v, &said).max(overlap(&mine, &words(&what_it_says(kind, &p.text))));
            (p, s)
        })
        .collect();
    // of equal ones the last, as they were always compared
    all.reverse();
    all.sort_by(|a, b| b.1.total_cmp(&a.1));
    all.truncate(n);
    Ok(all)
}

/// The plain text of a record: a decision's Decision section, a rule's line.
pub fn plain(kind: Kind, text: &str) -> String {
    what_it_says(kind, text)
}

/// What a piece says, when it is one records are compared with.
pub fn said(kind: Kind, text: &str) -> Option<String> {
    matches!(kind, Kind::Rule | Kind::Decision | Kind::Error)
        .then(|| what_it_says(kind, text))
        .filter(|t| !t.trim().is_empty())
}

/// Reads a new record and the ones not read yet for meaning, before the
/// project is locked for the write: others wait for that lock, and the
/// comparison under it then takes no model.
fn read_before(project: &Project, kind: Kind, text: &str) {
    let _ = Index::open(project).and_then(|index| near(&index, kind, text, 1));
}

/// The record in force on the same subject as `text`, if there is one.
fn on_its_subject(index: &Index, kind: Kind, text: &str) -> Result<Option<Piece>> {
    let two = near(index, kind, text, 2)?;
    let next = two.get(1).map_or(0.0, |p| p.1);
    Ok(two
        .into_iter()
        .next()
        .filter(|(_, close)| *close >= SAME_SUBJECT || *close >= STANDS_OUT.0 && close - next >= STANDS_OUT.1)
        .map(|p| p.0))
}

/// The piece of a kind closest to `text`, with its similarity.
fn nearest(index: &Index, kind: Kind, text: &str) -> Result<Option<(Piece, f32)>> {
    let best = near(index, kind, text, 1)?.pop();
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

pub(crate) fn folded(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.to_lowercase()
        .replace('ı', "i")
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect()
}

/// A text's words: lower case, accents off (kuruş = kurus).
pub(crate) fn words(text: &str) -> Vec<String> {
    let mut w: Vec<String> =
        folded(text).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect();
    w.sort();
    w.dedup();
    w
}

/// Whether two texts are the same words in the same order: one statement,
/// whatever its capitals, accents and marks. Anything else that is close may
/// say the opposite.
pub(crate) fn same_words(a: &str, b: &str) -> bool {
    folded(a)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .eq(folded(b).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()))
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

/// Whether a text gives no short title of its own: its first sentence is
/// longer than one, and is cut.
pub fn title_is_cut(text: &str) -> bool {
    let first = sentences(text).map(str::trim).find(|s| !s.is_empty()).unwrap_or("");
    first.chars().count() > TITLE
}

/// Characters of a title.
const TITLE: usize = 60;

/// A short title: the first sentence, cut at a word near 60 characters.
fn title_of(text: &str) -> String {
    let first = sentences(text).map(str::trim).find(|s| !s.is_empty()).unwrap_or("");
    if first.chars().count() <= TITLE {
        return first.to_string();
    }
    let mut out = String::new();
    for w in first.split_whitespace() {
        if out.chars().count() + w.chars().count() > TITLE {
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

#[cfg(test)]
mod locked_record_tests {
    use super::*;
    use crate::project::{Home, files::WriteLock};

    fn test_project(temp: &tempfile::TempDir) -> Result<Project> {
        Home { root: temp.path().to_path_buf() }.create_project("records")
    }

    fn input<'a>(text: &'a str, title: Option<&'a str>) -> DecisionInput<'a> {
        DecisionInput { text, title, why: None, alternatives: None, supersedes: None, commit: None }
    }

    #[test]
    fn a_waiting_explicit_rule_write_uses_the_rule_already_inserted_under_lock() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = test_project(&temp)?;
        let file = project.note_file(RULES_FILE);
        let lock = WriteLock::take(&project.meta_dir())?;
        let text = "Reconcile every invoice in UTC before settlement";
        let ready = std::sync::Barrier::new(2);
        let written = std::thread::scope(|scope| {
            let p = &project;
            let ready = &ready;
            // Use the same advisory lock as the other write operation.
            let writer = scope.spawn(move || {
                ready.wait();
                rule(p, text, Some("Another group"))
            });
            ready.wait();
            std::fs::write(&file, format!("---\ntype: rule\n---\n## Billing\n- r1: {text}\n"))?;
            drop(lock);
            writer.join().expect("rule writer")
        })?;
        assert_eq!(written.id, "r1");
        assert!(written.what.starts_with("updated"));
        let saved = std::fs::read_to_string(file)?;
        assert_eq!(saved.lines().filter_map(rule_line).count(), 1);
        assert!(saved.contains("## Billing"));
        assert!(!saved.contains("Another group"));
        Ok(())
    }

    #[test]
    fn only_the_current_rule_line_can_be_replaced() {
        let piece = Piece { id: "r1".into(), path: RULES_FILE.into(), text: "Always review invoices".into() };
        for live in [
            "- r1: Never review invoices",
            "- r2: Always review invoices",
            "- r1: Always review invoices\n- r1: Another statement",
        ] {
            let mut n = Note::parse(live);
            assert!(replace_rule_line(&mut n, true, &piece, "Review every invoice").is_err());
            assert_eq!(n.body, live);
        }
        let mut n = Note::parse("- r1: Always review invoices\n- r2: Prefer the old report");
        replace_rule_line(&mut n, true, &piece, "Review every invoice").unwrap();
        assert_eq!(n.body, "- r1: Review every invoice\n- r2: Prefer the old report");
    }

    #[test]
    fn parallel_writers_select_decision_match_and_free_path_under_the_lock() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = test_project(&temp)?;
        let a = "Render prepared invoices in landscape PDF orientation";
        let b = "Schedule greenhouse irrigation before sunrise and plant beans";
        let title = "Shared title";
        let lock = WriteLock::take(&project.meta_dir())?;
        let same = std::sync::Barrier::new(3);
        let written = std::thread::scope(|scope| {
            let p = &project;
            let barrier = &same;
            let left = scope.spawn(move || {
                barrier.wait();
                decision(p, &input(a, Some(title)))
            });
            let right = scope.spawn(move || {
                barrier.wait();
                decision(p, &input(b, Some(title)))
            });
            barrier.wait();
            let file = project.note_file("decisions/shared-title");
            let original = format!("---\nid: d1\ntype: decision\ntitle: {title}\n---\n## Decision\n{a}\n");
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(file, original)?;
            drop(lock);
            let updated = left.join().expect("first decision writer")?;
            let created = right.join().expect("second decision writer")?;
            Ok::<_, anyhow::Error>((updated, created))
        })?;
        assert_eq!(written.0.id, "d1");
        assert!(written.0.what.starts_with("updated"));
        assert_ne!(written.1.id, "d1");
        assert_eq!(written.1.what, "created");
        assert!(std::fs::read_to_string(project.note_file("decisions/shared-title"))?.contains(a));
        assert!(std::fs::read_to_string(project.note_file("decisions/shared-title-2"))?.contains(b));
        assert_eq!(Index::open(&project)?.notes_of(Kind::Decision)?.len(), 2);
        Ok(())
    }
}
