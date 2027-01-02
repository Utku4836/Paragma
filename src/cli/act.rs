//! What pg does by itself after project work: the handoff of a conversation
//! that ended without one, from what it did and committed; and local
//! suggestions. All of it can be taken back with `pg undo`.

use crate::index::update_note;
use crate::kernel::Facts;
use crate::note::Note;
use crate::output::now;
use crate::project::{Project, plan};
use crate::safe::{self, By};
use crate::state::State;
use crate::state::journal::Did;
use anyhow::Result;

/// A draft record not confirmed in this many days is no longer offered as
/// the known fix (it stays, marked, for `pg find`).
pub const DRAFT_DAYS: i64 = 14;

/// The section of rules.md pg's draft rules went to (before 0.6: kept for
/// the drafts written then).
pub const DRAFT_RULES: &str = "Drafts (written by pg)";

/// The end of a handoff's heading when pg wrote it.
const BY_PG: &str = "(written by pg)";
/// Commits named in such a handoff.
const COMMITS: usize = 6;
/// Files left without a commit named in it.
const UNCOMMITTED: usize = 8;
/// A commit this long after a conversation's last sign may still be its.
const AFTER: i64 = 120;

/// Writes the handoff of each conversation that stopped without one: what it
/// did, and the commits made meanwhile in the project's folders. One written
/// by the agent is never touched, and its own, when it comes back, replaces
/// pg's. A line for each, to say in the brief.
pub fn handoffs_for_stopped(
    project: &Project,
    state: &State,
    facts: &Facts,
    folders: &[std::path::PathBuf],
) -> Result<Vec<String>> {
    use crate::output::{ago, date_time};
    let mut said = Vec::new();
    if crate::db::copied() || !crate::kernel::gate::may_write(facts, "handoff") {
        return Ok(said);
    }
    let index = std::cell::OnceCell::new();
    let title = |id: &str| {
        let index = index.get_or_init(|| crate::index::Index::open(project).ok()).as_ref()?;
        if id.starts_with('r') {
            return index.pieces_of(crate::note::Kind::Rule).ok()?.into_iter().find(|p| p.id == id).map(|p| p.text);
        }
        let note = index.note_by_ref(id).ok()??;
        let text = crate::project::files::read_text(&project.dir.join(&note.path)).ok()?;
        let title = Note::parse(&text).props.text("title").filter(|t| !t.trim().is_empty()).map(str::to_string);
        Some(title.unwrap_or_else(|| note.path.trim_end_matches(".md").to_string()))
    };
    for s in crate::kernel::conversations::stopped(facts, title) {
        let key = format!("auto-handoff:{}", s.conversation);
        if state.get(&key).and_then(|v| v.parse::<i64>().ok()).is_some_and(|seq| seq >= s.last_seq) {
            continue; // written already for what it did
        }
        let mine = format!("handoff:{}", s.conversation);
        let earlier = state.get(&mine).filter(|h| h.ends_with(BY_PG));
        let place = if s.folder.is_empty() { String::new() } else { format!(" · {}", s.folder) };
        let heading = format!("{}{place} {BY_PG}", date_time(s.last_at));
        let mut commits: Vec<String> =
            folders.iter().flat_map(|f| crate::code::git::commits_between(f, s.first_at, s.last_at + AFTER)).collect();
        let more = commits.len().saturating_sub(COMMITS);
        commits.drain(..more);
        let commits = match (commits.is_empty(), more) {
            (true, _) => String::new(),
            (false, 0) => format!(" Commits in that time: {}.", commits.join("; ")),
            (false, n) => format!(" Commits in that time: {} and {n} before them.", commits.join("; ")),
        };
        let left = left_off(state, facts, &s, folders);
        let text = format!("Stopped without a handoff; from what it did: {}.{commits}{left}", s.what);
        let (text, _) = crate::record::secrets::mask(&text);
        let change = safe::change(By::Auto, "handoff");
        update_note(project, plan::FILE, |n, exists, _| {
            if !exists {
                n.props.set_text("type", crate::note::Kind::Project.as_str());
                n.props.set_text("title", project.name.clone());
            }
            // two pg opening at once write it once
            plan::remove_handoff(n, &heading);
            plan::add_handoff(n, &heading, &text, earlier.as_deref());
            Ok(())
        })?;
        state.set(&mine, &heading)?;
        state.set(&key, &s.last_seq.to_string())?;
        let seq = state.record_numbered(Did::Auto {
            what: "handoff".into(),
            target: s.conversation.clone(),
            detail: heading.clone(),
        })?;
        let seq = done_by_pg(&change, project, seq);
        // the brief says it here, not again as a hint
        state.say(&[format!("cut:{}:{}", s.conversation, s.last_seq)])?;
        let who = if s.folder.is_empty() { "a conversation" } else { &s.folder };
        said.push(format!(
            "{who} stopped without a handoff ({}); pg wrote one from what it did: {}.{commits} (pg undo {seq}){}",
            ago(s.last_at, now()),
            s.what,
            // on this computer only: not kept with the handoff
            log_of(&s.conversation).map(|p| format!("; its own log: {}", p.display())).unwrap_or_default()
        ));
    }
    Ok(said)
}

/// The log an agent keeps of a conversation, on this computer: what was said
/// last is read there when the handoff is not enough. pg copies none of it.
fn log_of(conversation: &str) -> Option<std::path::PathBuf> {
    let (agent, id) = conversation.split_once(':')?;
    if id.len() < 8 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let home = |var: &str, folder: &str| {
        std::env::var_os(var).map(std::path::PathBuf::from).or_else(|| Some(std::env::home_dir()?.join(folder)))
    };
    let (root, depth) = match agent {
        "claude" => (home("CLAUDE_CONFIG_DIR", ".claude")?.join("projects"), 1),
        "codex" => (home("CODEX_HOME", ".codex")?.join("sessions"), 3),
        _ => return None,
    };
    let mut folders = vec![root];
    for _ in 0..depth {
        folders = folders
            .iter()
            .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
    }
    folders.iter().flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten()).map(|e| e.path()).find(|p| {
        p.extension().is_some_and(|x| x == "jsonl")
            && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.ends_with(id))
    })
}

/// Where a conversation cut short left its work: the step it had taken, the
/// check that failed last with its first error, and the files it left
/// without a commit. What the next one needs to go on, and would otherwise
/// look for.
fn left_off(
    state: &State,
    facts: &Facts,
    s: &crate::kernel::conversations::Stopped,
    folders: &[std::path::PathBuf],
) -> String {
    use crate::output::{flat, one_line};
    let mut out = String::new();
    let step =
        facts.journal.iter().rev().filter(|e| e.conversation == s.conversation && e.at >= s.first_at).find_map(|e| {
            match e.did {
                Did::Take { step } if step > 0 => Some(step),
                _ => None,
            }
        });
    if let Some((n, text)) = step.and_then(|n| facts.steps.iter().find(|(m, _)| *m == n)) {
        out.push_str(&format!(" It was at step {n}: {}.", one_line(text, 80).trim_end_matches('.')));
    }
    if let Ok(Some(run)) = state.last_run_of(&s.conversation, s.first_at)
        && run.exit != 0
    {
        let error = run.errors.first().map(|e| format!(": {}", flat(e, 160))).unwrap_or_default();
        out.push_str(&format!(
            " Its last check failed, start there: pg run -- {}{error}.",
            one_line(&run.command, 120)
        ));
    }
    let written = |f: &std::path::Path| {
        let at = std::fs::metadata(f).and_then(|m| m.modified()).ok()?;
        Some(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
    };
    // a file another conversation is known to have edited is that one's
    let edited = |p: &str, mine: bool| {
        facts.journal.iter().any(|e| {
            (e.conversation == s.conversation) == mine
                && matches!(&e.did, Did::Edit { file } if file == p || file.ends_with(&format!("/{p}")))
        })
    };
    let mut files: Vec<String> = Vec::new();
    for folder in folders {
        let changed = crate::code::git::checkout_status(folder).map(|c| c.paths).unwrap_or_default();
        // of its time: the user's own changes, before or since, are not its
        files.extend(
            changed
                .into_iter()
                .filter(|p| edited(p, true) || !edited(p, false))
                .filter(|p| written(&folder.join(p)).is_some_and(|at| at >= s.first_at && at <= s.last_at + AFTER)),
        );
    }
    if !files.is_empty() {
        let more = files.len().saturating_sub(UNCOMMITTED);
        let more = if more > 0 { format!(" (+{more})") } else { String::new() };
        files.truncate(UNCOMMITTED);
        out.push_str(&format!(" Changed in that time, not committed: {}{more}.", files.join(", ")));
    }
    out
}

/// Errors whose known fix was shown in several conversations
/// (kernel/errors.rs): the same mistake again and again. Said once each, with
/// where a lesson goes; pg writes nothing (a lesson is the agent's to say).
/// Lines to say in the brief.
pub fn repeated_errors(project: &Project, state: &State, facts: &Facts) -> Result<Vec<String>> {
    use crate::kernel::errors;
    if !crate::kernel::gate::may_say("repeat") {
        return Ok(Vec::new());
    }
    let candidates = errors::repeats(facts, &[]);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let index = crate::index::Index::open(project)?;
    let rules = crate::project::files::read_text(&project.note_file(crate::record::RULES_FILE)).unwrap_or_default();
    let covered_by_rule = errors::cited(&rules);
    let mut out = Vec::new();
    for r in candidates {
        let track = state.track(&r.error)?;
        // a fix that did not help the last time is no lesson yet
        if track.failed_last > 0 || covered_by_rule.contains(&r.error) {
            continue;
        }
        let Some(row) = index.note_by_ref(&r.error)? else { continue };
        if row.kind != crate::note::Kind::Error {
            continue;
        }
        let Some(exact) = super::skill::local_skill(project, &row.path) else { continue };
        let note = crate::note::Note::parse(&exact);
        if note.props.text("superseded_by").is_some()
            || matches!(note.props.text("status"), Some("superseded" | "archived"))
        {
            continue;
        }
        let symptom = note.section("Symptom").unwrap_or_default();
        let text = if let Some(existing) = super::skill::existing_for_record(project, &index, &r.error, &symptom) {
            format!(
                "{} recurred in {} conversations. Its skill is {existing:?}: read it first, and correct it when it did not prevent the error.",
                r.error, r.conversations
            )
        } else {
            errors::repeat_line(&r, &project.name)
        };
        if state.claim(&format!("repeat:{}", r.error), &r.conversations.to_string())? {
            out.push(text);
        }
    }
    Ok(out)
}

/// Suspected flaky behavior is a local suggestion, not a newly written note.
pub fn flaky_records(project: &Project, state: &State, command: &str) -> Result<Vec<String>> {
    use crate::kernel::errors;
    let command = crate::testrun::normalized(command);
    let mut said = Vec::new();
    for f in errors::flaky(&state.runs(None, 200)?).into_iter().filter(|f| f.command == command) {
        let key = format!("flaky:{}:{}", f.command, f.test);
        if state.get(&key).is_some() {
            continue;
        }
        let line = errors::flaky_line(&f);
        let index = crate::index::Index::open(project)?;
        if index.error_with_signature(&crate::record::signature::normalize(&line))?.is_some() {
            state.set(&key, "known")?;
            continue;
        }
        state.set(&key, "said")?;
        said.push(format!(
            "{} failed {} of the last {} runs and passed with the same code: possibly flaky. No note written. To keep it, use pg write --error {:?} --cause \"...\"",
            f.test, f.fails, f.runs, line
        ));
    }
    Ok(said)
}

/// At a handoff, the fixes shown whose tests still failed (state/outcome.rs):
/// a dated line on each record, so every computer knows the fix did not
/// help this time.
pub fn outcome_lines(
    project: &Project,
    state: &State,
    facts: &Facts,
    missed: &[(String, String, Vec<String>)],
) -> Result<()> {
    if !crate::kernel::gate::may_write(facts, "outcome") {
        return Ok(()); // the known fix says it from this computer's outcomes
    }
    let index = crate::index::Index::open(project)?;
    for (id, command, tests) in missed {
        let Some(row) = index.note_by_ref(id)? else { continue };
        let line = crate::kernel::errors::outcome_line(&crate::output::date(now()), command, tests);
        let change = safe::change(By::Auto, "outcome");
        update_note(project, &row.path, |n, _, _| {
            let section = n.section("Outcomes").unwrap_or_default();
            n.set_section("Outcomes", &if section.is_empty() { line.clone() } else { format!("{section}\n{line}") });
            Ok(())
        })?;
        let seq = state.record_numbered(Did::Auto {
            what: "outcome".into(),
            target: id.clone(),
            detail: format!("{}\t{line}", row.path),
        })?;
        done_by_pg(&change, project, seq);
    }
    Ok(())
}

/// The commands that passed here, kept in the project note's "How it
/// runs" (state.db is not synced: another computer reads them there). Not
/// when someone changed what pg wrote: then theirs stays.
pub fn keep_recipes(project: &Project, state: &State, facts: &Facts) -> Result<()> {
    use crate::kernel::errors::{RECIPE_SECTION, recipe_section};
    let Some(text) = recipe_section(facts) else { return Ok(()) };
    if state.get("recipe:off").is_some() {
        return Ok(());
    }
    if !crate::kernel::gate::may_write(facts, "recipe") {
        return Ok(()); // the brief says them from the runs
    }
    let path = project.note_file(plan::FILE);
    let note = crate::project::files::read_text(&path).map(|t| Note::parse(&t)).unwrap_or_default();
    let now_there = note.section(RECIPE_SECTION);
    let mine = state.get("recipe:written");
    match &now_there {
        Some(t) if t.trim() == text.trim() => return Ok(()),
        // someone wrote it or changed what pg wrote: theirs
        Some(t) if mine.as_deref().map(str::trim) != Some(t.trim()) => return Ok(()),
        _ => {}
    }
    let change = safe::change(By::Auto, "recipe");
    update_note(project, plan::FILE, |n, exists, _| {
        if !exists {
            n.props.set_text("type", crate::note::Kind::Project.as_str());
            n.props.set_text("title", project.name.clone());
        }
        n.set_section(RECIPE_SECTION, &text);
        Ok(())
    })?;
    state.set("recipe:written", &text)?;
    let seq = state.record_numbered(Did::Auto {
        what: "recipe".into(),
        target: plan::FILE.into(),
        detail: now_there.unwrap_or_default().replace('\n', "\u{1f}"),
    })?;
    done_by_pg(&change, project, seq);
    Ok(())
}

/// The number pg undo takes an action of pg's own back by: its change's.
fn done_by_pg(change: &safe::trash::Change, project: &Project, seq: i64) -> i64 {
    change.event(&project.name, seq);
    change.number().and_then(|n| i64::try_from(n).ok()).unwrap_or(seq)
}

/// Whether a record is a draft, and still offered (younger than
/// `DRAFT_DAYS`).
pub fn draft_state(note: &Note) -> Option<bool> {
    if note.props.text("status") != Some("draft") {
        return None;
    }
    let seen = note.props.text("last_seen").and_then(crate::output::parse_date);
    Some(seen.is_none_or(|t| now() - t < DRAFT_DAYS * 86_400))
}

/// The steps this conversation took (`pg steps --take`) since `since` that
/// are still open, with their texts: at `pg finish` without `--done`, named
/// in its handoff as worked on and asked about.
pub fn taken_open(project: &Project, state: &State, since: i64) -> Result<Vec<(usize, String)>> {
    let mine = crate::state::conversation::key();
    let mut taken: Vec<usize> = Vec::new();
    for e in state.journal_of("take", since)?.into_iter().filter(|e| e.conversation == mine) {
        if let Did::Take { step } = e.did
            && !taken.contains(&step)
        {
            taken.push(step);
        }
    }
    if taken.is_empty() {
        return Ok(Vec::new());
    }
    let note =
        crate::project::files::read_text(&project.note_file(plan::FILE)).map(|t| Note::parse(&t)).unwrap_or_default();
    let steps = plan::steps(&note);
    Ok(taken
        .into_iter()
        .filter_map(|k| steps.get(k.checked_sub(1)?).filter(|s| s.open()).map(|s| (k, s.text.clone())))
        .collect())
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/act.rs"]
mod tests;
