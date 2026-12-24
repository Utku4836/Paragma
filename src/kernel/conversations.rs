//! The conversations expert: what the conversations on a project did and
//! are doing, told from the event log. It says who stopped without a
//! handoff, who is at work now and
//! which steps they took, the notes they left for the others, what this
//! conversation's own work calls for (a plan, a handoff), steps left open
//! through several handoffs, the questions waiting on the user, due dates,
//! documents read again and again, and the state the memory is in (drafts
//! waiting, archived notes read again, what could be tidier).

use super::{Facts, Hint};
use crate::output::{ago, count, one_line};
use crate::state::journal::{Did, Entry};
use std::collections::{BTreeSet, HashMap};

/// A conversation quiet this long after changing something, with no
/// handoff, has stopped (cut, closed, out of context).
pub const QUIET: i64 = 20 * 60;

/// The user's own changes, made in pg's interface: not a conversation
/// that hands off.
pub const INTERFACE: &str = "interface";

/// A conversation that changed the project and ended without a handoff.
pub struct Stopped {
    pub conversation: String,
    /// Its folder's name ("" when not known).
    pub folder: String,
    pub first_at: i64,
    pub last_at: i64,
    pub last_seq: i64,
    /// "wrote r3; ran cargo test 4x (last: 1 failing)"
    pub what: String,
}

/// The other conversations quiet for `QUIET` after changing the project,
/// without `pg finish`: pg writes their handoff (cli/act.rs).
pub fn stopped(f: &Facts) -> Vec<Stopped> {
    let mut by: HashMap<&str, Vec<&Entry>> = HashMap::new();
    for e in f.journal.iter().filter(|e| e.conversation != f.me && e.conversation != INTERFACE) {
        by.entry(e.conversation.as_str()).or_default().push(e);
    }
    let mut out: Vec<Stopped> = by
        .into_iter()
        .filter_map(|(conversation, all)| {
            let after = match all.iter().rposition(|e| matches!(e.did, Did::Finish { .. })) {
                Some(i) => &all[i + 1..],
                None => &all[..],
            };
            let (first, last) = (after.first()?, after.last()?);
            if f.now - last.at < QUIET || !after.iter().any(|e| e.did.changes()) {
                return None;
            }
            let what = summary(after);
            (!what.is_empty()).then(|| Stopped {
                conversation: conversation.to_string(),
                folder: f.folders.get(conversation).cloned().unwrap_or_default(),
                first_at: first.at,
                last_at: last.at,
                last_seq: last.seq,
                what,
            })
        })
        .collect();
    out.sort_by_key(|s| s.last_seq);
    out
}

/// Conversations that changed the project and stopped without `pg finish`,
/// told from the event log; and this conversation's own work when it was
/// compacted. This is an activity cue, not a written handoff.
pub fn cut_short(f: &Facts) -> Vec<Hint> {
    let mut by: HashMap<&str, Vec<&Entry>> = HashMap::new();
    for e in &f.journal {
        by.entry(e.conversation.as_str()).or_default().push(e);
    }
    let mut out = Vec::new();
    let mut convs: Vec<&&str> = by.keys().collect();
    convs.sort();
    for conv in convs.into_iter().filter(|c| **c != INTERFACE) {
        let all = &by[*conv];
        // what it did since its last handoff
        let after = match all.iter().rposition(|e| matches!(e.did, Did::Finish { .. })) {
            Some(i) => &all[i + 1..],
            None => &all[..],
        };
        if !after.iter().any(|e| e.did.changes()) {
            continue;
        }
        let Some(last) = after.last() else { continue };
        let what = summary(after);
        if what.is_empty() {
            continue;
        }
        if *conv == f.me {
            if f.compacted {
                out.push(Hint {
                    key: format!("so-far:{conv}:{}", last.seq),
                    weight: 90,
                    text: format!("this conversation before it was compacted (no handoff yet): {what}"),
                    why: "compacted: what it did may be gone from its context".into(),
                });
            }
            continue;
        }
        if f.now - last.at < QUIET {
            continue; // still at work: the brief lists it as such
        }
        let who = f.folders.get(*conv).filter(|x| !x.is_empty()).map(String::as_str).unwrap_or("a conversation");
        out.push(Hint {
            key: format!("cut:{conv}:{}", last.seq),
            weight: 80,
            text: format!("{who} stopped without a handoff ({}): {what}", ago(last.at, f.now)),
            why: "changed the project, then nothing, and no pg finish".into(),
        });
    }
    out
}

/// The other conversations working here now (busy within `QUIET`, no
/// handoff yet): two at once may step on each other.
pub fn at_work(f: &Facts) -> Vec<Hint> {
    let mut last: HashMap<&str, &Entry> = HashMap::new();
    for e in &f.journal {
        last.insert(e.conversation.as_str(), e);
    }
    let mut busy: Vec<&&Entry> = last
        .iter()
        .filter(|(c, e)| **c != f.me && f.now - e.at < QUIET && !matches!(e.did, Did::Finish { .. }))
        .map(|(_, e)| e)
        .collect();
    if busy.is_empty() {
        return Vec::new();
    }
    busy.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.conversation.cmp(&b.conversation)));
    // by folder: "shop ×2 (just now)"
    let mut by_folder: Vec<(&str, usize, i64)> = Vec::new();
    for e in &busy {
        let who =
            f.folders.get(&e.conversation).filter(|x| !x.is_empty()).map(String::as_str).unwrap_or("a conversation");
        match by_folder.iter_mut().find(|b| b.0 == who) {
            Some(b) => b.1 += 1,
            None => by_folder.push((who, 1, e.at)),
        }
    }
    let names: Vec<String> = by_folder
        .iter()
        .take(3)
        .map(|(who, n, at)| {
            let times = if *n > 1 { format!(" ×{n}") } else { String::new() };
            format!("{who}{times} ({})", ago(*at, f.now))
        })
        .collect();
    let key = busy.iter().map(|e| format!("{}:{}", e.conversation, e.seq)).collect::<Vec<_>>().join(",");
    vec![Hint {
        key: format!("work:{key}"),
        weight: 85,
        text: format!("other conversations at work, not finished: {}", names.join(", ")),
        why: "busy here in the last minutes, no handoff".into(),
    }]
}

/// Another conversation at work changes a file this one changed too, in
/// the last hour: the two may undo each other's work.
pub fn same_files(f: &Facts) -> Vec<Hint> {
    let since = f.now - HOLD;
    let mine: Vec<&str> = f
        .journal
        .iter()
        .filter(|e| e.conversation == f.me && e.at >= since)
        .filter_map(|e| if let Did::Edit { file } = &e.did { Some(file.as_str()) } else { None })
        .collect();
    if mine.is_empty() {
        return Vec::new();
    }
    let finished: Vec<&str> =
        f.journal.iter().filter(|e| matches!(e.did, Did::Finish { .. })).map(|e| e.conversation.as_str()).collect();
    let mut out: Vec<Hint> = Vec::new();
    for e in f.journal.iter().rev() {
        let Did::Edit { file } = &e.did else { continue };
        if e.conversation == f.me
            || e.conversation == INTERFACE
            || f.now - e.at >= QUIET
            || !mine.contains(&file.as_str())
            || finished.contains(&e.conversation.as_str())
        {
            continue;
        }
        let key = format!("samefile:{}:{file}", e.conversation);
        if out.iter().any(|h| h.key == key) {
            continue;
        }
        let who = f
            .folders
            .get(&e.conversation)
            .filter(|x| !x.is_empty())
            .map(String::as_str)
            .unwrap_or("another conversation");
        out.push(Hint {
            key,
            weight: 92,
            text: format!(
                "{who} is changing {file} too ({}): agree on who does what before going on (pg write --tell \"...\")",
                ago(e.at, f.now)
            ),
            why: "two conversations at work changed the same file".into(),
        });
    }
    out.truncate(3);
    out
}

/// A step taken lasts while its conversation works: until its handoff, or
/// this long quiet.
pub const HOLD: i64 = 60 * 60;
/// A note between conversations is news this long.
pub const NEWS: i64 = 24 * 60 * 60;
/// One that no conversation has seen yet waits this long for the next.
const WAITS: i64 = 14 * 24 * 60 * 60;

/// Who has taken a step.
#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub conversation: String,
    /// When it was taken.
    pub at: i64,
}

/// The steps taken now, by number: the last take of each, while the
/// conversation that took it has not handed off and is not quiet for `HOLD`.
pub fn claims(f: &Facts) -> std::collections::BTreeMap<usize, Claim> {
    let mut last: HashMap<&str, (i64, i64)> = HashMap::new(); // conversation -> (last event, last finish)
    let mut taken: std::collections::BTreeMap<usize, Claim> = std::collections::BTreeMap::new();
    for e in &f.journal {
        let l = last.entry(e.conversation.as_str()).or_insert((0, i64::MIN));
        l.0 = l.0.max(e.at);
        match &e.did {
            Did::Finish { .. } => l.1 = e.at,
            Did::Take { step } if *step > 0 => {
                taken.insert(*step, Claim { conversation: e.conversation.clone(), at: e.at });
            }
            _ => {}
        }
    }
    taken.retain(|_, c| {
        let (seen, finished) = last.get(c.conversation.as_str()).copied().unwrap_or((0, i64::MIN));
        finished < c.at && f.now - seen < HOLD
    });
    taken
}

/// "(taken by shop, 5 min ago)" or "(yours)" for a step, when taken.
pub fn claim_mark(f: &Facts, claims: &std::collections::BTreeMap<usize, Claim>, step: usize) -> String {
    match claims.get(&step) {
        Some(c) if c.conversation == f.me => " (yours)".to_string(),
        Some(c) => {
            let who = f
                .folders
                .get(&c.conversation)
                .filter(|x| !x.is_empty())
                .map(String::as_str)
                .unwrap_or("another conversation");
            format!(" (taken by {who}, {})", ago(c.at, f.now))
        }
        None => String::new(),
    }
}

/// Notes the other conversations left here (pg write --tell) in the last day, each
/// said once.
pub fn told(f: &Facts) -> Vec<Hint> {
    f.journal
        .iter()
        .filter(|e| e.conversation != f.me)
        .filter(|e| {
            let seen = || f.said_log.iter().any(|s| s.key == format!("told:{}", e.seq));
            f.now - e.at < NEWS || (f.now - e.at < WAITS && !seen())
        })
        .filter_map(|e| match &e.did {
            Did::Told { text } => {
                let who = if e.conversation == INTERFACE {
                    "the user"
                } else {
                    f.folders
                        .get(&e.conversation)
                        .filter(|x| !x.is_empty())
                        .map(String::as_str)
                        .unwrap_or("another conversation")
                };
                Some(Hint {
                    key: format!("told:{}", e.seq),
                    weight: 95,
                    text: format!("from {who} ({}): {}", ago(e.at, f.now), one_line(text, 200)),
                    why: "another conversation here left it for the others".into(),
                })
            }
            _ => None,
        })
        .collect()
}

/// What a stretch of the log did, in one line: "wrote r3, n5; added 2
/// steps; ran cargo test 4x (last: 2 failing); edited src/a.rs, src/b.rs".
pub fn summary(entries: &[&Entry]) -> String {
    let mut written: Vec<&str> = Vec::new();
    let mut steps = 0;
    let mut runs: Vec<(&str, usize, &Did)> = Vec::new(); // command, times, last
    let mut edits: Vec<&str> = Vec::new();
    let mut moved = 0;
    let mut removed = 0;
    for e in entries {
        match &e.did {
            Did::Write { id, .. } if !id.is_empty() && !written.contains(&id.as_str()) => written.push(id),
            Did::Step { .. } => steps += 1,
            Did::Run { command, .. } => match runs.iter_mut().find(|r| r.0 == command) {
                Some(r) => {
                    r.1 += 1;
                    r.2 = &e.did;
                }
                None => runs.push((command, 1, &e.did)),
            },
            Did::Edit { file } if !edits.contains(&file.as_str()) => edits.push(file),
            Did::Mv { .. } => moved += 1,
            Did::Rm { .. } => removed += 1,
            _ => {}
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if !written.is_empty() {
        let more = written.len().saturating_sub(8);
        let ids = written.iter().take(8).copied().collect::<Vec<_>>().join(", ");
        parts.push(format!("wrote {ids}{}", if more > 0 { format!(" (+{more})") } else { String::new() }));
    }
    if steps > 0 {
        parts.push(format!("added {}", crate::output::count(steps, "step")));
    }
    for (command, times, last) in runs.iter().rev().take(2) {
        let result = match last {
            Did::Run { passed: true, .. } => "last passed".to_string(),
            Did::Run { failing: n, .. } if *n > 0 => format!("last: {n} failing"),
            _ => "last failed".to_string(),
        };
        let times = if *times > 1 { format!(" {times}x") } else { String::new() };
        parts.push(format!("ran {}{times} ({result})", one_line(command, 50)));
    }
    if !edits.is_empty() {
        let more = edits.len().saturating_sub(5);
        let shown = edits.iter().take(5).copied().collect::<Vec<_>>().join(", ");
        parts.push(format!("edited {shown}{}", if more > 0 { format!(" (+{more})") } else { String::new() }));
    }
    if moved + removed > 0 {
        parts.push(format!("moved or removed {}", crate::output::count((moved + removed) as i64, "note")));
    }
    parts.join("; ")
}

/// What could be tidier (the last sleep looked): one line, the list in pg
/// doctor.
pub fn tidier(f: &Facts) -> Vec<Hint> {
    let Some(first) = f.tidy.first() else { return Vec::new() };
    let more = f.tidy.len() - 1;
    vec![Hint {
        key: format!("tidy:{}", f.tidy.len()),
        weight: 30,
        text: format!(
            "the notes could be tidier: {first}{}",
            if more > 0 { format!(" (+{more} more: pg doctor)") } else { String::new() }
        ),
        why: "notes nearly the same, a note on several topics, or a folder with one note".into(),
    }]
}

/// Handoffs of other conversations that left an open step untouched
/// before it is asked about.
pub const STUCK_AFTER: usize = 3;
/// Conversations that read an archived note before it is worth bringing
/// back.
pub const REVIVE_AFTER: usize = 2;
/// Days a draft waits for its cause.
pub const DRAFT_DAYS: i64 = 14;

/// Open steps that several conversations handed off around without taking
/// or closing them: still wanted now? (`steps`: open ones, number and text.)
/// A step added within the log counts from then.
pub fn stuck_steps(f: &Facts) -> Vec<Hint> {
    let mut stuck: Vec<(usize, &str, usize)> = Vec::new();
    for (n, text) in &f.steps {
        // from when it was added, if the log has it
        let from = f
            .journal
            .iter()
            .rposition(|e| matches!(&e.did, Did::Step { text: t } if t == text))
            .map(|i| i + 1)
            .unwrap_or(0);
        let after = &f.journal[from.min(f.journal.len())..];
        if after.iter().any(|e| matches!(e.did, Did::Take { step } if step == *n)) {
            continue;
        }
        let finished: BTreeSet<&str> =
            after.iter().filter(|e| matches!(e.did, Did::Finish { .. })).map(|e| e.conversation.as_str()).collect();
        if finished.len() >= STUCK_AFTER {
            stuck.push((*n, text, finished.len()));
        }
    }
    if stuck.is_empty() {
        return Vec::new();
    }
    let shown: Vec<String> = stuck.iter().take(3).map(|(n, t, _)| format!("{n}. {}", one_line(t, 50))).collect();
    let numbers: Vec<String> = stuck.iter().map(|(n, _, _)| n.to_string()).collect();
    let most = stuck.iter().map(|s| s.2).max().unwrap_or(0);
    vec![Hint {
        key: format!("stuck:{}", numbers.join(",")),
        weight: 25,
        text: format!(
            "open through {most} handoffs, nobody took them: {}{} (still wanted? later: pg steps --defer {}; not wanted: pg steps --drop <number>)",
            shown.join("; "),
            if stuck.len() > 3 { format!(" +{}", stuck.len() - 3) } else { String::new() },
            numbers.join(",")
        ),
        why: format!("{STUCK_AFTER}+ conversations handed off without taking or closing them"),
    }]
}

/// Drafts pg wrote that nobody confirmed for `DRAFT_DAYS`: no longer
/// offered as a known fix; worth a cause, or taking out.
pub fn stale_drafts(f: &Facts) -> Vec<Hint> {
    let old: Vec<&str> =
        f.drafts.iter().filter(|(_, at)| f.now - at >= DRAFT_DAYS * 86_400).map(|(id, _)| id.as_str()).collect();
    if old.is_empty() {
        return Vec::new();
    }
    let shown: Vec<&str> = old.iter().take(6).copied().collect();
    vec![Hint {
        key: format!("drafts:{}", old.join(",")),
        weight: 20,
        text: format!(
            "{} pg wrote waited {DRAFT_DAYS}+ days for a cause: {}{} (worth keeping: pg write --error \"<its line>\" --cause \"...\"; not: pg rm <id>)",
            count(old.len() as i64, "draft"),
            shown.join(", "),
            if old.len() > 6 { format!(" +{}", old.len() - 6) } else { String::new() }
        ),
        why: "drafts unconfirmed for two weeks are no longer offered".into(),
    }]
}

/// Archived notes read in full again in `REVIVE_AFTER` conversations or
/// more since they were archived: worth bringing back.
pub fn archive_revival(f: &Facts) -> Vec<Hint> {
    let mut out = Vec::new();
    for (id, path) in &f.archived {
        // since it was archived, when the log has it: reads before say nothing
        let plain = path.strip_prefix(".archive/").unwrap_or(path);
        let since = f
            .journal
            .iter()
            .filter(|e| match &e.did {
                Did::Rm { what } => what == id || what == plain || what == path,
                Did::Mv { to, .. } => to == path || to.trim_end_matches(".md") == path.trim_end_matches(".md"),
                _ => false,
            })
            .map(|e| e.at)
            .max()
            .unwrap_or(i64::MIN);
        let readers: BTreeSet<&str> =
            f.reads.iter().filter(|(r, _, at)| r == id && *at > since).map(|(_, conv, _)| conv.as_str()).collect();
        if readers.len() < REVIVE_AFTER {
            continue;
        }
        out.push(Hint {
            key: format!("revive:{id}"),
            weight: 22,
            text: format!(
                "{id} was archived (unused for long) but was read again in {} conversations: back in use? pg write --confirm {id}",
                readers.len()
            ),
            why: "an archived note in use again".into(),
        });
    }
    out
}

/// A handoff without what is next, while steps are open: the next
/// conversation starts from it. Told by the form `pg finish` asks for,
/// "<what was done>; <what is next>", not by words of a language.
pub fn thin_handoff(summary: &str, open_steps: usize) -> Option<Hint> {
    if open_steps == 0 {
        return None;
    }
    let next = summary.split_once(';').map(|(_, n)| n.trim()).unwrap_or("");
    if next.chars().filter(|c| c.is_alphanumeric()).count() >= 2 {
        return None;
    }
    Some(Hint {
        key: "thin-handoff".into(),
        weight: 50,
        text: format!(
            "the handoff says what was done, not what is next ({} open): pg finish again with \"<what was done>; <what is next>\" (it replaces this one)",
            count(open_steps as i64, "step")
        ),
        why: "a handoff without its part after ';', steps still open".into(),
    })
}

/// How much of a usage limit is gone when it is time to keep the work, and
/// when it is time to stop.
const KEEP_AT: f64 = 90.0;
const STOP_AT: f64 = 95.0;

/// The agent is about to run out: what is not kept by then waits in a
/// conversation nobody can go on with. Said at each of the two marks, once
/// for a window of the limit.
pub fn near_limit(f: &Facts) -> Vec<Hint> {
    let Some(w) = f.limits.iter().filter(|w| w.used >= KEEP_AT).max_by(|a, b| a.used.total_cmp(&b.used)) else {
        return Vec::new();
    };
    let stop = w.used >= STOP_AT;
    let what = if stop {
        "stop at a safe place now and keep where it stands"
    } else {
        "keep the work before it is cut: tested code committed or noted, what is next with pg write"
    };
    vec![Hint {
        key: format!("limit:{}:{}:{}", w.name, w.resets_at, if stop { "stop" } else { "keep" }),
        weight: 95,
        text: format!(
            "{} usage limit at {:.0}% (starts anew in {}): {what}",
            w.name,
            w.used,
            until(w.resets_at - f.now)
        ),
        why: "the agent's own numbers, on this computer".into(),
    }]
}

/// "40 min", "3 h 10 min", "2 days": how long a wait is.
fn until(secs: i64) -> String {
    let min = (secs.max(0) + 59) / 60;
    match min {
        0..60 => format!("{min} min"),
        60..2880 if min % 60 == 0 => format!("{} h", min / 60),
        60..2880 => format!("{} h {} min", min / 60, min % 60),
        _ => format!("{} days", min / 1440),
    }
}

/// Days before a due date it is said.
pub const DUE_AHEAD: i64 = 2;

/// This conversation's events since its last handoff.
fn mine_since_handoff(f: &Facts) -> Vec<&crate::state::journal::Entry> {
    let mine: Vec<&crate::state::journal::Entry> = f.journal.iter().filter(|e| e.conversation == f.me).collect();
    let from = mine.iter().rposition(|e| matches!(e.did, Did::Finish { .. })).map(|i| i + 1).unwrap_or(0);
    mine[from..].to_vec()
}

/// Work without a recorded plan: this conversation changed code (seen by
/// the hooks) or ran the tests twice, while the project has no open step
/// and it recorded none. Told by what was done, not by what was said.
pub fn unplanned_work(f: &Facts) -> Vec<Hint> {
    if !f.steps.is_empty() {
        return Vec::new();
    }
    let mine = mine_since_handoff(f);
    let edits = mine.iter().filter(|e| matches!(e.did, Did::Edit { .. })).count();
    let runs = mine.iter().filter(|e| matches!(e.did, Did::Run { .. })).count();
    let planned = mine.iter().any(|e| matches!(e.did, Did::Step { .. }));
    if planned || (edits == 0 && runs < 2) {
        return Vec::new();
    }
    vec![Hint {
        key: format!("unplanned:{}", f.me),
        weight: 70,
        text: "this work has no recorded plan: pg open --goal \"...\" --step \"...\" (every step of the user's plan, also the later ones, and --decision for each decision): the next conversation knows only what is recorded".into(),
        why: "code changed or tests ran, no step recorded, none open".into(),
    }]
}

/// Reads of a document before keeping it is worth saying: by this many
/// conversations, or this many times in all.
pub const KEEP_CONVERSATIONS: usize = 2;
pub const KEEP_READS: usize = 3;

/// The same path, compared: without case, with '/'.
pub fn same_path(p: &str) -> String {
    p.trim().replace('\\', "/").to_lowercase()
}

/// A document read again and again that is not kept with the notes: the
/// next conversation would look for it again.
pub fn keep_file(f: &Facts) -> Vec<Hint> {
    let mut by: std::collections::BTreeMap<String, (String, BTreeSet<&str>, usize)> = std::collections::BTreeMap::new();
    for e in &f.journal {
        if let Did::ReadFile { file } = &e.did {
            let k = same_path(file);
            let entry = by.entry(k).or_insert_with(|| (file.clone(), BTreeSet::new(), 0));
            entry.1.insert(e.conversation.as_str());
            entry.2 += 1;
        }
    }
    let mut out = Vec::new();
    for (k, (file, convs, reads)) in by {
        if f.kept.contains(&k) || (convs.len() < KEEP_CONVERSATIONS && reads < KEEP_READS) {
            continue;
        }
        let name = file.rsplit(['/', '\\']).next().unwrap_or(&file).to_string();
        out.push(Hint {
            key: format!("keep:{k}"),
            weight: 40,
            text: format!(
                "{name} was read {reads} times here{}: keep it with the notes so a later conversation finds it: pg write <topic>/<note> --file \"{file}\"",
                if convs.len() > 1 { format!(", in {} conversations", convs.len()) } else { String::new() }
            ),
            why: "a document read again and again, not kept".into(),
        });
    }
    out
}

/// Notes due within `DUE_AHEAD` days, or past due.
pub fn due_soon(f: &Facts) -> Vec<Hint> {
    let Some(today) = crate::output::parse_date(&crate::output::date(f.now)) else { return Vec::new() };
    let mut near: Vec<(i64, &str, &str, &str)> = f
        .dues
        .iter()
        .filter_map(|(id, title, date)| {
            let days = (crate::output::parse_date(date)? - today) / 86_400;
            (days <= DUE_AHEAD).then_some((days, id.as_str(), title.as_str(), date.as_str()))
        })
        .collect();
    if near.is_empty() {
        return Vec::new();
    }
    near.sort();
    let shown: Vec<String> = near
        .iter()
        .take(4)
        .map(|(d, id, title, date)| {
            format!("{id} {} {date} ({})", one_line(title, 40), crate::project::items::when(*d))
        })
        .collect();
    vec![Hint {
        key: format!("due:{}", near.iter().map(|n| format!("{}={}", n.1, n.3)).collect::<Vec<_>>().join(",")),
        weight: 75,
        text: format!(
            "due: {}{} (pg ls --due; done or moved: pg write <note> --due <date>|none)",
            shown.join("; "),
            if near.len() > 4 { format!(" +{}", near.len() - 4) } else { String::new() }
        ),
        why: "a due date is near or past".into(),
    }]
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/kernel/conversations.rs"]
mod tests;
