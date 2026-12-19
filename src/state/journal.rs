//! The event log: everything a conversation did that pg saw, in order, kept
//! in `state.db`'s `events` table. Written only here and only appended to
//! (one row per event; a later event can say what an earlier one became,
//! never by changing it), so many pg at once never overwrite each other and
//! what happened can always be read back: what a conversation did since its
//! last handoff, what a conversation cut short left, which files it edited.
//!
//! The rows keep the plain form of earlier versions (action, target,
//! detail), which older and newer pg read alike.

use super::{State, conversation};
use crate::output::now;
use anyhow::Result;
use rusqlite::params;

/// What a conversation did.
#[derive(Clone, Debug, PartialEq)]
pub enum Did {
    /// Opened the project (or got its brief again after it was compacted).
    Open,
    /// Searched: the query and the ids shown.
    Find {
        query: String,
        ids: Vec<String>,
    },
    /// Read a record right after a search: the search was about it.
    Picked {
        query: String,
        id: String,
    },
    /// Wrote a record or a note: what kind (rule, decision, a note's path),
    /// its id and what happened ("created", "updated: ...").
    Write {
        kind: String,
        id: String,
        what: String,
    },
    /// Saved a secret (its title only).
    Secret {
        title: String,
        new: bool,
    },
    /// Added a step to the plan.
    Step {
        text: String,
    },
    /// Handed off.
    Finish {
        summary: String,
    },
    Mv {
        from: String,
        to: String,
    },
    Rm {
        what: String,
    },
    /// Changed a code file (seen by a hook).
    Edit {
        file: String,
    },
    /// Notes kept to show after an edit (a hook), and when they were shown.
    AfterEdit {
        files: String,
        ids: Vec<String>,
    },
    AfterEditShown {
        of: i64,
    },
    /// Ran a command: passed, or how many tests failed.
    Run {
        command: String,
        passed: bool,
        failing: usize,
    },
    /// A run fixed the tests a failing run had: its first error line.
    Fixed {
        line: String,
        tests: Vec<String>,
    },
    /// A known fix was shown for a failing command.
    FixShown {
        id: String,
        command: String,
        tests: Vec<String>,
    },
    /// Something offered to the agent once (a plan, a rule).
    Offered {
        what: String,
        about: String,
    },
    /// Asked once to hand off (the Stop hook, before 0.8; kept in old logs).
    AskedFinish,
    /// Took a step of the plan: the others see it taken.
    Take {
        step: usize,
    },
    /// A short note for the other conversations here.
    Told {
        text: String,
    },
    /// Something pg did by itself, inside memory (decision level 1): what
    /// ("handoff", "draft", "closed"), what it is about, and what undoing it
    /// needs. `pg undo` lists and takes back these.
    Auto {
        what: String,
        target: String,
        detail: String,
    },
    /// An automatic action taken back (`pg undo`): its event's number.
    Undone {
        of: i64,
    },
    /// Read a document that is not in memory (a workbook, a PDF): seen by
    /// the hooks, or by pg read.
    ReadFile {
        file: String,
    },
    /// An action of another version of pg, kept as it was.
    Other {
        action: String,
        target: String,
        detail: String,
    },
}

/// One event, with when and by which conversation.
#[derive(Clone, Debug)]
pub struct Entry {
    pub seq: i64,
    pub at: i64,
    pub conversation: String,
    pub did: Did,
}

/// Observations of one project-local revision in one conversation.
#[derive(Debug)]
pub(crate) struct SkillReceipt<'a> {
    pub latest: &'a Entry,
    pub path: &'a str,
    pub revision: &'a str,
    pub suggested: Option<i64>,
    pub statusless: bool,
    pub opened: Option<i64>,
    /// Recorded receipt time and the earlier run event it references.
    pub reported: Option<(i64, i64)>,
}

/// Never join two different conversations or revisions. A missing open
/// is absence of evidence, not a claim about an external client's usage.
pub(crate) fn skill_receipts(events: &[Entry]) -> Vec<SkillReceipt<'_>> {
    let mut receipts = std::collections::HashMap::new();
    let mut runs = std::collections::HashMap::new();
    for e in events {
        if matches!(e.did, Did::Run { passed: true, failing: 0, .. }) {
            runs.insert(e.seq, e.conversation.as_str());
        }
        let Did::Other { action, target, detail } = &e.did else { continue };
        let (revision, run_event) = if action == "skill-use-reported" {
            let Some((revision, link)) = detail.split_once(':') else { continue };
            let Ok(run_event) = link.parse::<i64>() else { continue };
            if run_event <= 0 || run_event >= e.seq || runs.get(&run_event) != Some(&e.conversation.as_str()) {
                continue;
            }
            (revision, Some(run_event))
        } else if matches!(action.as_str(), "skill-suggested" | "skill-advisory" | "skill-opened") {
            (detail.as_str(), None)
        } else {
            continue;
        };
        if revision.len() != 64
            || !revision.bytes().all(|b| b.is_ascii_hexdigit())
            || target.is_empty()
            || target.len() > 200
            || target.chars().any(char::is_control)
        {
            continue;
        }
        let receipt = receipts.entry((e.conversation.as_str(), target.as_str(), revision)).or_insert(SkillReceipt {
            latest: e,
            path: target,
            revision,
            suggested: None,
            statusless: false,
            opened: None,
            reported: None,
        });
        receipt.latest = e;
        match action.as_str() {
            "skill-suggested" | "skill-advisory" => {
                receipt.suggested = Some(e.at);
                receipt.statusless = action == "skill-advisory";
            }
            "skill-opened" => receipt.opened = Some(e.at),
            "skill-use-reported" => receipt.reported = run_event.map(|seq| (e.at, seq)),
            _ => {}
        }
    }
    let mut out: Vec<_> = receipts.into_values().collect();
    out.sort_unstable_by_key(|receipt| receipt.latest.seq);
    out
}

fn words(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_string).collect()
}

impl Did {
    /// The row: action, target, detail.
    fn row(&self) -> (String, String, String) {
        let s = |x: &str| x.to_string();
        match self {
            Did::Open => (s("open"), String::new(), String::new()),
            Did::Find { query, ids } => (s("find"), query.clone(), ids.join(" ")),
            Did::Picked { query, id } => (s("picked"), query.clone(), id.clone()),
            Did::Write { kind, id, what } => (s("write"), kind.clone(), format!("{id} {what}")),
            Did::Secret { title, new } => (s("secret"), title.clone(), s(if *new { "added" } else { "replaced" })),
            Did::Step { text } => (s("step"), text.clone(), String::new()),
            Did::Finish { summary } => (s("finish"), String::new(), summary.clone()),
            Did::Mv { from, to } => (s("mv"), from.clone(), to.clone()),
            Did::Rm { what } => (s("rm"), what.clone(), String::new()),
            Did::Edit { file } => (s("edit"), file.clone(), String::new()),
            Did::AfterEdit { files, ids } => (s("after-edit"), files.clone(), ids.join(" ")),
            Did::AfterEditShown { of } => (s("after-edit-shown"), of.to_string(), String::new()),
            Did::Run { command, passed, failing } => {
                (s("run"), command.clone(), if *passed { s("pass") } else { format!("fail {failing}") })
            }
            Did::Fixed { line, tests } => (s("fixed"), line.clone(), tests.join(", ")),
            Did::FixShown { id, command, tests } => {
                (s("fix-shown"), id.clone(), format!("{}\t{}", crate::testrun::normalized(command), tests.join("\t")))
            }
            Did::Offered { what, about } => (format!("{what}-offered"), about.clone(), String::new()),
            Did::AskedFinish => (s("ask-finish"), String::new(), String::new()),
            Did::Take { step } => (s("take"), step.to_string(), String::new()),
            Did::Told { text } => (s("tell"), text.clone(), String::new()),
            Did::Auto { what, target, detail } => (s("auto"), what.clone(), format!("{target}\t{detail}")),
            Did::Undone { of } => (s("undone"), of.to_string(), String::new()),
            Did::ReadFile { file } => (s("read-file"), file.clone(), String::new()),
            Did::Other { action, target, detail } => (action.clone(), target.clone(), detail.clone()),
        }
    }

    /// The event a row holds (rows of every version of pg).
    pub fn from_row(action: &str, target: &str, detail: &str) -> Did {
        let (t, d) = (target.to_string(), detail.to_string());
        match action {
            "open" => Did::Open,
            "find" => Did::Find { query: t, ids: words(detail) },
            "picked" => Did::Picked { query: t, id: d },
            "write" => {
                let (id, what) = detail.split_once(' ').unwrap_or((detail, ""));
                Did::Write { kind: t, id: id.to_string(), what: what.to_string() }
            }
            "secret" => Did::Secret { title: t, new: detail == "added" },
            "step" => Did::Step { text: t },
            "finish" => Did::Finish { summary: d },
            "mv" => Did::Mv { from: t, to: d },
            "rm" => Did::Rm { what: t },
            "edit" => Did::Edit { file: t },
            "after-edit" => Did::AfterEdit { files: t, ids: words(detail) },
            "after-edit-shown" => Did::AfterEditShown { of: target.parse().unwrap_or(0) },
            "run" => Did::Run {
                command: t,
                passed: detail == "pass",
                failing: detail.strip_prefix("fail").map(|n| n.trim().parse().unwrap_or(0)).unwrap_or(0),
            },
            "fixed" => Did::Fixed {
                line: t,
                tests: detail.split(", ").filter(|x| !x.is_empty()).map(str::to_string).collect(),
            },
            "fix-shown" => {
                let mut parts = detail.split('\t');
                let command = parts.next().unwrap_or("").to_string();
                Did::FixShown { id: t, command, tests: parts.filter(|x| !x.is_empty()).map(str::to_string).collect() }
            }
            "ask-finish" => Did::AskedFinish,
            "take" => Did::Take { step: target.parse().unwrap_or(0) },
            "tell" => Did::Told { text: t },
            "auto" => {
                let (tg, de) = detail.split_once('\t').unwrap_or((detail, ""));
                Did::Auto { what: t, target: tg.to_string(), detail: de.to_string() }
            }
            "undone" => Did::Undone { of: target.parse().unwrap_or(0) },
            "read-file" => Did::ReadFile { file: t },
            a if a.ends_with("-offered") => Did::Offered { what: a.trim_end_matches("-offered").to_string(), about: t },
            _ => Did::Other { action: action.to_string(), target: t, detail: d },
        }
    }

    /// Whether it changed the project (memory or code), as opposed to
    /// looking at it.
    pub fn changes(&self) -> bool {
        matches!(
            self,
            Did::Write { .. }
                | Did::Secret { .. }
                | Did::Step { .. }
                | Did::Mv { .. }
                | Did::Rm { .. }
                | Did::Edit { .. }
                | Did::Run { .. }
        )
    }
}

/// In an after-edit event, a trailing star ranks a symbol match over a file match.
#[cfg(test)]
pub const BY_SYMBOL: &str = "*";

impl State {
    /// Appends what this conversation did to the log.
    pub fn record(&self, did: Did) -> Result<()> {
        let (action, target, detail) = did.row();
        self.db.execute(
            "INSERT INTO events(at, conversation, action, target, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![now(), conversation::key(), action, target, detail],
        )?;
        Ok(())
    }

    /// Appends what this conversation did, and gives its number.
    pub fn record_numbered(&self, did: Did) -> Result<i64> {
        self.record(did)?;
        Ok(self.db.last_insert_rowid())
    }

    /// The greeting dedup marker alone is not a durable receipt.
    pub(crate) fn observed_skill_open(&self, path: &str, revision: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE conversation=?1 AND action='skill-opened' AND target=?2 AND detail=?3)",
            params![conversation::key(), path, revision],
            |r| r.get(0),
        )?)
    }

    /// Explicit confirmations only, in time order, without materializing
    /// unrelated events or counting ordinary reads as confirmations.
    pub fn confirmations(&self, since: i64) -> Result<std::collections::HashMap<String, Vec<i64>>> {
        let mut st = self
            .db
            .prepare("SELECT at,detail FROM events WHERE action='write' AND target='confirm' AND at>=?1 ORDER BY at")?;
        let mut rows = st.query([since])?;
        let mut out = std::collections::HashMap::<String, Vec<i64>>::new();
        while let Some(row) = rows.next()? {
            if let Some(detail) = row.get::<_, Option<String>>(1)?
                && let Some(id) = detail.split_whitespace().next()
            {
                out.entry(id.into()).or_default().push(row.get(0)?);
            }
        }
        Ok(out)
    }

    /// The log of one kind of event since a time, oldest first.
    pub fn journal_of(&self, action: &str, since: i64) -> Result<Vec<Entry>> {
        Ok(self.journal(since)?.into_iter().filter(|e| e.did.row().0 == action).collect())
    }

    /// The log since a time, oldest first, of every conversation.
    pub fn journal(&self, since: i64) -> Result<Vec<Entry>> {
        let mut st = self.db.prepare_cached(
            "SELECT rowid, at, conversation, action, target, detail FROM events WHERE at >= ?1 ORDER BY rowid",
        )?;
        let rows = st.query_map([since], |r| {
            Ok(Entry {
                seq: r.get(0)?,
                at: r.get(1)?,
                conversation: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                did: Did::from_row(
                    &r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    &r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    &r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                ),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/state/journal.rs"]
mod tests;

#[cfg(test)]
mod skill_receipt_tests {
    use super::*;

    #[test]
    fn skill_receipts_preserve_scope_revision_and_partial_evidence() {
        let old = "a".repeat(64);
        let new = "b".repeat(64);
        let event = |seq, conversation: &str, action: &str, detail: &str| Entry {
            seq,
            at: seq * 10,
            conversation: conversation.into(),
            did: Did::Other {
                action: action.into(),
                detail: detail.into(),
                target: "atlas-skills/billing/window".into(),
            },
        };
        let events = [
            event(1, "codex:a", "skill-suggested", &old),
            event(2, "codex:a", "skill-opened", &old),
            event(3, "codex:b", "skill-suggested", &old),
            event(4, "codex:a", "skill-advisory", &new),
            event(5, "codex:b", "skill-opened", "not-a-revision"),
            Entry {
                seq: 6,
                at: 60,
                conversation: "codex:a".into(),
                did: Did::Run { command: "fixture check".into(), passed: true, failing: 0 },
            },
            event(7, "codex:a", "skill-use-reported", &format!("{old}:6")),
            event(8, "codex:b", "skill-use-reported", &format!("{old}:6")),
            event(9, "codex:a", "skill-use-reported", &format!("{new}:999")),
        ];
        let receipts = skill_receipts(&events);
        assert_eq!(receipts.len(), 3);
        assert_eq!(receipts[0].latest.conversation, "codex:b");
        assert_eq!(receipts[0].suggested, Some(30));
        assert_eq!(receipts[0].opened, None);
        assert_eq!(receipts[1].revision, new);
        assert_eq!(receipts[1].opened, None);
        assert!(receipts[1].statusless);
        assert!(!receipts[2].statusless);
        assert_eq!(receipts[2].revision, old);
        assert_eq!(receipts[2].suggested, Some(10));
        assert_eq!(receipts[2].opened, Some(20));
        assert_eq!(receipts[2].reported, Some((70, 6)));
        assert!(receipts[0].reported.is_none());
        assert!(receipts[1].reported.is_none());
    }
}
