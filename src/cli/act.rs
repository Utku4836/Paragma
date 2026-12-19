//! Local suggestions and evidence after project work. Handoffs and new
//! recovery notes are written only by the explicit memory commands.

use crate::index::update_note;
use crate::kernel::Facts;
#[cfg(test)]
use crate::kernel::conversations::QUIET;
use crate::note::Note;
#[cfg(test)]
use crate::output::ago;
use crate::output::now;
use crate::project::{Project, plan};
use crate::state::State;
use crate::state::journal::Did;
use anyhow::Result;

/// A draft record not confirmed in this many days is no longer offered as
/// the known fix (it stays, marked, for `pg find`).
pub const DRAFT_DAYS: i64 = 14;

/// The section of rules.md pg's draft rules went to (before 0.6: kept for
/// the drafts written then).
pub const DRAFT_RULES: &str = "Drafts (written by pg)";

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
        if track.helped_count == 0 || track.failed_last > 0 || covered_by_rule.contains(&r.error) {
            continue;
        }
        let Some(row) = index.note_by_ref(&r.error)? else { continue };
        if row.kind != crate::note::Kind::Error {
            continue;
        }
        let Some(exact) = super::skill::local_skill(project, &row.path) else { continue };
        let note = crate::note::Note::parse(&exact);
        if note.props.text("superseded_by").is_some()
            || matches!(note.props.text("status"), Some("superseded" | "archived" | "draft"))
        {
            continue;
        }
        let symptom = note.section("Symptom").unwrap_or_default();
        let text = if let Some(existing) = super::skill::existing_for_record(project, &index, &r.error, &symptom) {
            format!(
                "{} recurred in {} conversations and previously had passing tests after the fix was shown. Review the existing skill {existing:?} first; revise it only if the procedure changed.",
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
        update_note(project, &row.path, |n, _, _| {
            let section = n.section("Outcomes").unwrap_or_default();
            n.set_section("Outcomes", &if section.is_empty() { line.clone() } else { format!("{section}\n{line}") });
            Ok(())
        })?;
        state.record_numbered(Did::Auto {
            what: "outcome".into(),
            target: id.clone(),
            detail: format!("{}\t{line}", row.path),
        })?;
    }
    Ok(())
}

/// The commands that passed here, kept in the project note's "How it
/// runs" (state.db is not synced: another computer reads them there). Not
/// when someone changed what pg wrote: then theirs stays.
pub fn keep_recipes(project: &Project, state: &State, facts: &Facts) -> Result<()> {
    use crate::kernel::errors::{RECIPE_SECTION, recipe_section};
    let Some(text) = recipe_section(facts) else { return Ok(()) };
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
    update_note(project, plan::FILE, |n, exists, _| {
        if !exists {
            n.props.set_text("type", crate::note::Kind::Project.as_str());
            n.props.set_text("title", project.name.clone());
        }
        n.set_section(RECIPE_SECTION, &text);
        Ok(())
    })?;
    state.set("recipe:written", &text)?;
    state.record_numbered(Did::Auto {
        what: "recipe".into(),
        target: plan::FILE.into(),
        detail: now_there.unwrap_or_default().replace('\n', "\u{1f}"),
    })?;
    Ok(())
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

/// Another conversation, still at work, changed one of these files (paths
/// as the hooks keep them): a key for each (said once) and who and when, to
/// say after an edit there.
#[cfg(test)] // 0.9 reference reader; v1 never renders an after-edit message.
pub fn others_editing(state: &State, files: &[String]) -> Result<Vec<(String, String)>> {
    let me = crate::state::conversation::key();
    let since = now() - QUIET;
    let journal = state.journal(since)?;
    let folders = state.folders(since)?;
    let mut out = Vec::new();
    for f in files {
        let norm = |p: &str| p.replace('\\', "/").to_lowercase();
        let hit = journal.iter().rev().find(|e| {
            e.conversation != me
                && matches!(&e.did, Did::Edit { file } if norm(file) == norm(f) || norm(file).ends_with(&format!("/{}", norm(f))) || norm(f).ends_with(&format!("/{}", norm(file))))
        });
        let Some(e) = hit else { continue };
        // gone since: it handed off
        if journal
            .iter()
            .any(|x| x.conversation == e.conversation && x.seq > e.seq && matches!(x.did, Did::Finish { .. }))
        {
            continue;
        }
        let who = folders
            .get(&e.conversation)
            .filter(|x| !x.is_empty())
            .cloned()
            .unwrap_or_else(|| "another conversation".into());
        let name = f.rsplit(['/', '\\']).next().unwrap_or(f);
        out.push((
            format!("conflict:{}:{name}", e.conversation),
            format!("{who} changed {name} {} and is still at work", ago(e.at, now())),
        ));
    }
    Ok(out)
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/act.rs"]
mod tests;
