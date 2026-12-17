//! An explicit maintenance review, not another automatic cleanup. Events
//! are deltas since a local checkpoint. Risks that still need attention
//! are a snapshot, even when they predate the checkpoint.

mod facts;
pub(in crate::cli) use facts::configure_facts;
mod pairs;

use super::Context;
use crate::code::stale::Staleness;
use crate::index::Index;
use crate::note::Kind;
use crate::output::{date_time, now};
use crate::project::Project;
use crate::record::signature;
use crate::state::State;
use anyhow::{Result, ensure};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

const MARK: &str = "maintenance:v1";
const MONTH: i64 = 30 * 86_400;
type Folders = BTreeMap<String, (u64, u64)>;

#[derive(Default)]
struct Review {
    // A score prioritises *review*. It never changes a record's relevance.
    items: Vec<(u8, String)>,
}

impl Review {
    fn add(&mut self, priority: u8, reason: String) {
        self.items.push((priority, reason));
    }

    fn lines(mut self) -> Vec<String> {
        self.items.sort_unstable_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.cmp(y)));
        self.items.dedup();
        self.items.into_iter().map(|(score, why)| format!("  {score:>3}/100  {why}")).collect()
    }
}

// Group by exact recorded command. A pass of a different command must not
// clear a failure. Never print raw commands, failing output or arguments.
#[derive(Default)]
struct Runs {
    total: usize,
    failed: usize,
    recovered: usize,
    pending: HashSet<String>,
    // signature -> (how many failed runs, most recent run)
    errors: BTreeMap<String, (usize, i64)>,
}

impl Runs {
    fn add(&mut self, at: i64, command: String, exit: i32, errors: &str) {
        self.total += 1;
        if exit == 0 {
            self.recovered += usize::from(self.pending.remove(&command));
            return;
        }
        self.failed += 1;
        self.pending.insert(command);
        let mut counted = HashSet::new();
        for line in errors.lines().filter(|s| !s.trim().is_empty()) {
            let key = signature::normalize(line);
            if counted.insert(key.clone()) {
                let row = self.errors.entry(key).or_default();
                row.0 += 1;
                row.1 = at;
            }
        }
    }

    fn collect(state: &State, previous: Option<i64>, since: i64, end: i64) -> Result<Self> {
        let mut st = state.conn().prepare(
            "SELECT at, command, exit, COALESCE(errors, '') FROM runs
             WHERE rowid > ?1 AND rowid <= ?2 AND (?3 OR at >= ?4) ORDER BY rowid",
        )?;
        let mut rows = st.query(params![previous.unwrap_or(0), end, previous.is_some(), since])?;
        let mut result = Self::default();
        while let Some(row) = rows.next()? {
            result.add(row.get(0)?, row.get(1)?, row.get(2)?, row.get_ref(3)?.as_str()?);
        }
        Ok(result)
    }

    fn summarize(&self, index: &Index, review: &mut Review) -> Result<String> {
        let mut repeated = 0;
        let mut unknown = 0;
        let mut known = HashMap::new();
        if self.errors.values().any(|(n, _)| *n >= 2) {
            for note in index.notes_of(Kind::Error)? {
                if let Some(key) = note.props["signature"].as_str() {
                    known.insert(key.to_string(), note.id);
                }
            }
        }
        for (signature, &(n, last)) in &self.errors {
            if n < 2 {
                continue;
            }
            repeated += 1;
            if let Some(id) = known.get(signature) {
                let score = 80 + n.min(14) as u8;
                review
                    .add(score, format!("{id}: same error in {n} failed runs, last {}: pg read {id}", date_time(last)));
            } else {
                unknown += 1;
            }
        }
        if unknown > 0 {
            review
                .add(75, format!("{unknown} repeating signatures without an exact record: check recent failing runs"));
        }
        Ok(format!(
            "  runs: {} total, {} failed; {} failure-to-pass recoveries, {} commands last failed; {} repeated error signatures",
            self.total,
            self.failed,
            self.recovered,
            self.pending.len(),
            repeated
        ))
    }
}

fn inventory(index: &Index, state: &State, since: i64, review: &mut Review) -> Result<(Folders, usize)> {
    let read: HashSet<String> = state.reads(since)?.into_iter().map(|(id, _, _)| id).collect();
    let mut folders = Folders::new();
    let mut unread = Vec::new();
    let mut st =
        index.db.prepare("SELECT path, COALESCE(id, ''), size, kind, COALESCE(status,'') FROM notes ORDER BY path")?;
    let mut rows = st.query([])?;
    while let Some(row) = rows.next()? {
        let path = row.get_ref(0)?.as_str()?;
        let id = row.get_ref(1)?.as_str()?;
        let folder = path.rsplit_once('/').map_or(".", |(dir, _)| dir);
        let stats = folders.entry(folder.to_string()).or_default();
        stats.0 += 1;
        stats.1 += row.get::<_, i64>(2)?.max(0) as u64;
        if row.get_ref(3)?.as_str()? != "note" || matches!(row.get_ref(4)?.as_str()?, "archived" | "superseded") {
            continue;
        }
        let rel = path.trim_end_matches(".md");
        if !read.contains(id) && !read.contains(&format!("path:{rel}")) {
            unread.push(if id.is_empty() { rel } else { id }.to_string());
        }
    }
    let n = unread.len();
    if n != 0 {
        unread.truncate(8);
        review.add(
            20,
            format!("{n} active notes not read in full in this interval: {} (pg read <id>)", unread.join(", ")),
        );
    }
    Ok((folders, n))
}

fn growth(before: &Folders, after: &Folders, review: &mut Review) {
    for (folder, &(n, bytes)) in after {
        let (old, size) = before.get(folder).copied().unwrap_or_default();
        let added = n.saturating_sub(old);
        let extra = bytes.saturating_sub(size);
        if added >= 10 || extra >= 128 * 1024 {
            review.add(40, format!("{folder}/ grew: {old} -> {n} notes, {size} -> {bytes} bytes (pg ls)"));
        }
    }
}

// Don't silently roll back a concurrently advanced checkpoint. This is the
// only maintenance write, and it is local to the selected project's state.
fn checkpoint(state: &State, old: Option<&str>, snapshot: &str) -> Result<()> {
    let saved = match old {
        None => state.claim(MARK, snapshot)?,
        Some(old) => {
            state
                .conn()
                .execute("UPDATE meta SET value = ?1 WHERE key = ?2 AND value = ?3", params![snapshot, MARK, old])?
                == 1
        }
    };
    ensure!(saved, "another review saved a checkpoint; run pg doctor --maintenance again");
    Ok(())
}

pub(super) fn run(cx: &Context, project: &Project, mark: bool, files: &[PathBuf]) -> Result<()> {
    let state = State::open(project)?;
    let local = facts::report(&state, files)?;
    let at = now();
    let prev = state.get(MARK);
    let before: Value = prev.as_deref().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
    let saved = before["at"].as_i64().filter(|t| (1..=at).contains(t));
    let since = saved.unwrap_or(at - MONTH);
    let end = state.conn().query_row("SELECT COALESCE(MAX(rowid), 0) FROM runs", [], |r| r.get::<_, i64>(0))?;
    let cursor = before["run"].as_i64().filter(|id| saved.is_some() && (0..=end).contains(id));
    let runs = Runs::collect(&state, cursor, since, end)?;
    let index = Index::open(project)?;
    let mut review = Review::default();
    let summary = runs.summarize(&index, &mut review)?;
    let (folders, _) = inventory(&index, &state, since, &mut review)?;
    if saved.is_some()
        && let Ok(previous) = serde_json::from_value::<Folders>(before["folders"].clone())
    {
        growth(&previous, &folders, &mut review);
    }
    let stale = super::super::sleep::outdated(project, &index, Staleness::preview(&cx.home, project))?;
    for (id, _) in &stale {
        review.add(85, format!("{id}: code changed or missing; verify before relying on it (pg read {id})"));
    }
    let (conflicts, similar) = pairs::collect(&index, &mut review)?;
    let lines = review.lines();
    let period = if saved.is_some() { "checkpoint" } else { "first review, 30 days" };
    println!("maintenance · {} · local activity since {} ({period}):", project.name, date_time(since));
    println!("{summary}");
    let events = state.journal(since)?;
    let receipts = crate::state::journal::skill_receipts(&events);
    if !receipts.is_empty() {
        let suggested = receipts.iter().filter(|r| r.suggested.is_some()).count();
        let opened = receipts.iter().filter(|r| r.opened.is_some()).count();
        let unchecked = receipts.iter().filter(|r| r.suggested.is_some() && r.opened.is_none()).count();
        let checked = receipts.iter().filter(|r| r.reported.is_some()).count();
        println!(
            "  skill receipts: {suggested} suggested, {opened} opened, {checked} reported uses with command-reported passes, {unchecked} suggestions with no opening observed"
        );
    }

    for line in local {
        println!("  {line}");
    }
    println!(
        "current review: {} code references to check, {conflicts} possible contradictions, {similar} near duplicates",
        stale.len()
    );
    for line in lines.iter().take(20) {
        println!("{line}");
    }
    if lines.len() > 20 {
        println!("  {} more findings; highest review priorities shown first", lines.len() - 20);
    }
    if mark {
        let snapshot = json!({"at":at,"run":end,"folders":folders}).to_string();
        checkpoint(&state, prev.as_deref(), &snapshot)?;
        println!("checkpoint saved on this computer; no notes changed");
    } else {
        println!("no checkpoint advanced; when reviewed: pg doctor --maintenance --checkpoint");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Home;
    use crate::testrun::Run;

    #[test]
    fn recoveries_are_per_command_and_signatures_per_run() {
        let mut runs = Runs::default();
        runs.add(100, "tests".to_string(), 1, "missing seat 1\nmissing seat 2");
        runs.add(110, "lint".to_string(), 0, "");
        assert_eq!(runs.recovered, 0);
        assert_eq!(runs.errors["missing seat <n>"].0, 1);
        runs.add(120, "tests".to_string(), 1, "missing seat 3");
        runs.add(125, "lint".to_string(), 4, "");
        runs.add(130, "tests".to_string(), 0, "");
        runs.add(135, "tests".to_string(), 0, "");
        assert_eq!(runs.recovered, 1);
        assert_eq!(runs.failed, 3);
        assert_eq!(runs.pending.len(), 1);
        assert_eq!(runs.errors["missing seat <n>"], (2, 120));
    }

    #[test]
    fn a_same_second_run_and_concurrent_review_are_not_lost() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = Home { root: dir.path().to_path_buf() }.create_project("check")?;
        let state = State::open(&project)?;
        let now = now();
        let run = Run { command: "test".into(), at: now, ..Run::default() };
        state.record_run(&run)?;
        checkpoint(&state, None, "first")?;
        state.record_run(&run)?;
        assert_eq!(Runs::collect(&state, Some(1), now, 2)?.total, 1);
        assert_eq!(Runs::collect(&state, None, now + 1, 2)?.total, 0);
        checkpoint(&state, Some("first"), "latest")?;
        assert!(checkpoint(&state, None, "competing").is_err());
        assert!(checkpoint(&state, Some("first"), "stale").is_err());
        assert_eq!(state.get(MARK).as_deref(), Some("latest"));
        Ok(())
    }

    #[test]
    fn review_honours_path_reads_and_excludes_archives_from_duplication() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = Home { root: dir.path().to_path_buf() }.create_project("notes")?;
        let state = State::open(&project)?;
        let body = "Invoices are issued once a month";
        std::fs::write(project.dir.join("external.md"), body)?;
        std::fs::write(project.dir.join("live.md"), format!("---\nid: n1\n---\n{body}"))?;
        std::fs::write(project.dir.join("archived.md"), format!("---\nid: n2\nstatus: archived\n---\n{body}"))?;
        let index = Index::open(&project)?;
        state.shown_in_full(&[("path:external".to_string(), 0)])?;
        let mut review = Review::default();
        let (_, n) = inventory(&index, &state, 1, &mut review)?;
        assert_eq!(n, 1);
        assert_eq!(pairs::collect(&index, &mut review)?, (0, 1));
        let lines = review.lines();
        assert!(lines[0].contains("n1") && !lines[0].contains("n2"));
        assert!(lines[1].contains("n1") && !lines[1].contains("external"));
        Ok(())
    }

    #[test]
    fn inspection_neither_rewrites_notes_nor_consumes_a_rename() -> Result<()> {
        use crate::state::links::Links;
        let dir = tempfile::tempdir()?;
        let home = Home { root: dir.path().join("memory") };
        let project = home.create_project("test")?;
        let src = dir.path().join("code");
        std::fs::create_dir(&src)?;
        Links::link(&home, &src, &project.name)?;
        let file = src.join("tax.rs");
        std::fs::write(&file, "fn old() -> u64 { 1 + 2 }")?;
        let note = project.dir.join("invoice.md");
        let text = "---
id: n1
symbols: [old]
code_state: tax.rs#old=aaaa
---
About tax";
        std::fs::write(&note, text)?;
        drop(crate::code::notes::open(&home, &project)?);
        let index = Index::open(&project)?;
        std::fs::write(&file, "fn renamed() -> u64 { 1 + 2 }")?;
        let drift = crate::cli::sleep::outdated(&project, &index, Staleness::preview(&home, &project))?;
        assert_eq!(drift.len(), 1);
        assert!(drift[0].1.contains("tax.rs#old"));
        assert_eq!(std::fs::read_to_string(&note)?, text);
        drop(crate::code::notes::open(&home, &project)?);
        assert!(std::fs::read_to_string(&note)?.contains("renamed"));
        Ok(())
    }

    #[test]
    fn folder_growth_is_relative_not_an_absolute_size_alarm() {
        let baseline = Folders::from([("old".to_string(), (200, 900_000)), ("new".to_string(), (1, 100))]);
        let current = Folders::from([("old".to_string(), (201, 900_001)), ("new".to_string(), (11, 500))]);
        let mut review = Review::default();
        growth(&baseline, &current, &mut review);
        let lines = review.lines();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("new/ grew"));
    }
}
