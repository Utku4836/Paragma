//! The autonomous mode's tables in the project's `state.db`, made when
//! first needed (older pg leave them alone):
//!
//! - `decide_jobs`: work waiting for the model (the queue);
//! - `decide_log`: every answer and what pg did with it (applied, would
//!   have done in dry mode, asked, left) — the weekly report and the
//!   calibration are read from it;
//! - `decide_asks`: what pg was not sure of and asks, until answered;
//! - `decide_ledger`: one verdict per possible action (gate.rs): applied,
//!   asked, refused, taken back, left; what has one is not decided again.
//!   The answers and the undos in it are the labels pg learns from.

use crate::output::now;
use crate::state::State;
use anyhow::Result;
use rusqlite::{OptionalExtension, params};

pub fn ensure(state: &State) -> Result<()> {
    // One schema check per connection, not per label, action or answer.
    if state.decision_tables_ready.get() {
        return Ok(());
    }
    state.conn().execute_batch(
        "CREATE TABLE IF NOT EXISTS decide_jobs(
             id INTEGER PRIMARY KEY, job TEXT NOT NULL, payload TEXT NOT NULL,
             at INTEGER NOT NULL, tries INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS decide_log(
             id INTEGER PRIMARY KEY, at INTEGER NOT NULL, job TEXT NOT NULL, question TEXT NOT NULL,
             version TEXT NOT NULL, model TEXT NOT NULL, sure REAL NOT NULL, answer TEXT NOT NULL,
             action TEXT NOT NULL, target TEXT NOT NULL, status TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS decide_asks(
             id INTEGER PRIMARY KEY, at INTEGER NOT NULL, conversation TEXT NOT NULL,
             text TEXT NOT NULL, action TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open');
         CREATE TABLE IF NOT EXISTS decide_ledger(
             fp TEXT PRIMARY KEY, at INTEGER NOT NULL, job TEXT NOT NULL, question TEXT NOT NULL,
             status TEXT NOT NULL, by TEXT NOT NULL DEFAULT 'model', sure REAL NOT NULL DEFAULT 0,
             seen TEXT NOT NULL DEFAULT '', ask INTEGER, target TEXT NOT NULL DEFAULT '',
             action TEXT NOT NULL DEFAULT '', input TEXT NOT NULL DEFAULT '',
             instructions TEXT NOT NULL DEFAULT '');
         CREATE TABLE IF NOT EXISTS decide_work(
             fp TEXT NOT NULL, at INTEGER NOT NULL, question TEXT NOT NULL, sure REAL NOT NULL,
             right INTEGER NOT NULL, PRIMARY KEY(fp, at));
         CREATE TABLE IF NOT EXISTS decide_commits(
             hash TEXT PRIMARY KEY, at INTEGER NOT NULL, subject TEXT NOT NULL, folder TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS decide_links(
             hash TEXT NOT NULL, ref TEXT NOT NULL, PRIMARY KEY(hash, ref));
         CREATE TABLE IF NOT EXISTS decide_cache(
             key TEXT PRIMARY KEY, at INTEGER NOT NULL, answers TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS decide_meter(
             day INTEGER NOT NULL, scope TEXT NOT NULL, model TEXT NOT NULL, role TEXT NOT NULL,
             calls INTEGER NOT NULL, tokens INTEGER NOT NULL, millis INTEGER NOT NULL,
             PRIMARY KEY(day, scope, model, role));",
    )?;
    // 0.7.3: why an action was staged, and the reviewer's (or the second
    // check's) answer; added to a 0.7.2 table where missing
    for col in ["reason TEXT NOT NULL DEFAULT ''", "second REAL NOT NULL DEFAULT -1"] {
        let _ = state.conn().execute(&format!("ALTER TABLE decide_ledger ADD COLUMN {col}"), []);
    }
    // Older verdicts and observed labels have no trustworthy resolved
    // worker. Keep them for undo and the fuses, not for lowering a line.
    for (table, column) in
        [("decide_ledger", "worker_model"), ("decide_ledger", "calibration"), ("decide_work", "calibration")]
    {
        let _ = state.conn().execute(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT NOT NULL DEFAULT ''"), []);
    }
    // A simultaneous migration may have added a column in the meantime.
    // An incomplete migration, though, must never enable application.
    state.conn().prepare("SELECT reason, second, worker_model, calibration FROM decide_ledger LIMIT 0")?;
    state.conn().prepare("SELECT calibration FROM decide_work LIMIT 0")?;
    state.decision_tables_ready.set(true);
    Ok(())
}

/// Successful uncached responses. No prompts, answers, service credentials
/// or note references are stored by this performance counter.
pub fn observe_reply(state: &State, scope: &str, model: &str, role: &str, tokens: u64, millis: u64) -> Result<()> {
    ensure(state)?;
    let day = now().div_euclid(86_400);
    state.conn().execute(
        "INSERT INTO decide_meter(day,scope,model,role,calls,tokens,millis)
         VALUES (?1,?2,?3,?4,1,?5,?6)
         ON CONFLICT(day,scope,model,role) DO UPDATE SET
             calls = calls + 1, tokens = tokens + excluded.tokens, millis = millis + excluded.millis",
        params![day, scope, model, role, tokens.min(i64::MAX as u64) as i64, millis.min(i64::MAX as u64) as i64],
    )?;
    Ok(())
}

pub fn trim_meter(state: &State) -> Result<()> {
    ensure(state)?;
    state.conn().execute("DELETE FROM decide_meter WHERE day < ?1", [now().div_euclid(86_400) - 30])?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub struct Meter {
    pub model: String,
    pub role: String,
    pub calls: i64,
    pub tokens: i64,
    pub mean_ms: i64,
}

pub fn meters(state: &State, scope: &str) -> Vec<Meter> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let day = now().div_euclid(86_400);
    let Ok(mut st) = state.conn().prepare(
        "SELECT model, role, SUM(calls), SUM(tokens), SUM(millis) / SUM(calls)
         FROM decide_meter WHERE scope = ?1 AND day BETWEEN ?2 AND ?3
         GROUP BY model, role ORDER BY MAX(day) DESC, SUM(calls) DESC, model, role LIMIT 8",
    ) else {
        return Vec::new();
    };
    st.query_map(params![scope, day - 6, day], |r| {
        Ok(Meter { model: r.get(0)?, role: r.get(1)?, calls: r.get(2)?, tokens: r.get(3)?, mean_ms: r.get(4)? })
    })
    .map(|r| r.flatten().collect())
    .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: i64,
    pub job: String,
    pub payload: serde_json::Value,
    pub tries: i64,
}

/// Puts work in the queue; the same job with the same payload once.
pub fn queue(state: &State, job: &str, payload: &serde_json::Value) -> Result<()> {
    ensure(state)?;
    let text = payload.to_string();
    state.conn().execute(
        "INSERT INTO decide_jobs(job, payload, at)
         SELECT ?1, ?2, ?3 WHERE NOT EXISTS
         (SELECT 1 FROM decide_jobs WHERE job = ?1 AND payload = ?2)",
        params![job, text, now()],
    )?;
    Ok(())
}

pub fn waiting(state: &State) -> Result<Vec<Job>> {
    ensure(state)?;
    let mut st = state.conn().prepare("SELECT id, job, payload, tries FROM decide_jobs ORDER BY id")?;
    let rows = st.query_map([], |r| {
        let payload: String = r.get(2)?;
        Ok(Job {
            id: r.get(0)?,
            job: r.get(1)?,
            payload: serde_json::from_str(&payload).unwrap_or_default(),
            tries: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn count_waiting(state: &State) -> i64 {
    if ensure(state).is_err() {
        return 0;
    }
    state.conn().query_row("SELECT COUNT(*) FROM decide_jobs", [], |r| r.get(0)).unwrap_or(0)
}

pub fn count_staged(state: &State) -> i64 {
    if ensure(state).is_err() {
        return 0;
    }
    state.conn().query_row("SELECT COUNT(*) FROM decide_ledger WHERE status = 'staged'", [], |r| r.get(0)).unwrap_or(0)
}

pub fn done(state: &State, id: i64) -> Result<()> {
    state.conn().execute("DELETE FROM decide_jobs WHERE id = ?1", [id])?;
    Ok(())
}

/// A job tried again later; after `MAX_TRIES` it is dropped.
pub fn tried(state: &State, id: i64) -> Result<()> {
    state.conn().execute("UPDATE decide_jobs SET tries = tries + 1 WHERE id = ?1", [id])?;
    state.conn().execute("DELETE FROM decide_jobs WHERE id = ?1 AND tries >= ?2", params![id, MAX_TRIES])?;
    Ok(())
}

pub const MAX_TRIES: i64 = 5;

/// One answer and what came of it.
pub struct Logged<'a> {
    pub job: &'a str,
    pub question: &'a str,
    pub model: &'a str,
    pub sure: f64,
    pub answer: &'a str,
    pub action: &'a str,
    pub target: &'a str,
    /// applied, dry, asked, left
    pub status: &'a str,
}

pub fn log(state: &State, l: &Logged) -> Result<()> {
    ensure(state)?;
    state.conn().execute(
        "INSERT INTO decide_log(at, job, question, version, model, sure, answer, action, target, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            now(),
            l.job,
            l.question,
            super::questions::VERSION,
            l.model,
            l.sure,
            l.answer,
            l.action,
            l.target,
            l.status
        ],
    )?;
    Ok(())
}

/// (status, count) of the log since a time.
pub fn tally(state: &State, since: i64) -> Vec<(String, i64)> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) = state
        .conn()
        .prepare("SELECT status, COUNT(*) FROM decide_log WHERE at >= ?1 GROUP BY status ORDER BY COUNT(*) DESC")
    else {
        return Vec::new();
    };
    st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?))).map(|r| r.flatten().collect()).unwrap_or_default()
}

/// What was done (or would have been, in dry mode) since a time: (at,
/// action, target, sure, status), newest first.
pub fn recent(state: &State, since: i64, limit: usize) -> Vec<(i64, String, String, f64, String)> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) = state.conn().prepare(
        "SELECT at, action, target, sure, status FROM decide_log WHERE at >= ?1 AND status IN ('applied', 'dry', 'asked', 'asked by the reviewer', 'rolled_back', 'interrupted', 'failed')
         ORDER BY id DESC LIMIT ?2",
    ) else {
        return Vec::new();
    };
    st.query_map(params![since, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .map(|r| r.flatten().collect())
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct Ask {
    pub id: i64,
    pub text: String,
    pub action: serde_json::Value,
    /// The conversation whose work it is about (empty: none).
    #[cfg(test)] // Historical per-conversation hook delivery; always kept in the database.
    pub conversation: String,
}

/// Keeps a question pg was not sure of; the same text once. Its number.
pub fn ask(state: &State, conversation: &str, text: &str, action: &serde_json::Value) -> Result<i64> {
    ensure(state)?;
    let there: Option<i64> =
        state.conn().query_row("SELECT id FROM decide_asks WHERE text = ?1", [text], |r| r.get(0)).optional()?;
    if let Some(id) = there {
        // asked again after it expired or went moot: open again, with the
        // action as it is now (else it would stay closed, and unseen)
        state.conn().execute(
            "UPDATE decide_asks SET status = 'open', at = ?2, action = ?3, conversation = ?4
             WHERE id = ?1 AND status IN ('expired', 'moot')",
            params![id, now(), action.to_string(), conversation],
        )?;
        return Ok(id);
    }
    state.conn().execute(
        "INSERT INTO decide_asks(at, conversation, text, action) VALUES (?1, ?2, ?3, ?4)",
        params![now(), conversation, text, action.to_string()],
    )?;
    Ok(state.conn().last_insert_rowid())
}

/// An open question closed without an answer: `moot` (nothing left to do)
/// or `expired` (waited too long).
pub fn close_ask(state: &State, id: i64, status: &str) -> Result<()> {
    state
        .conn()
        .execute("UPDATE decide_asks SET status = ?2 WHERE id = ?1 AND status = 'open'", params![id, status])?;
    Ok(())
}

/// Open questions older than a time: (id, action).
pub fn asks_before(state: &State, before: i64) -> Vec<(i64, serde_json::Value)> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) = state.conn().prepare("SELECT id, action FROM decide_asks WHERE status = 'open' AND at < ?1")
    else {
        return Vec::new();
    };
    st.query_map([before], |r| {
        let a: String = r.get(1)?;
        Ok((r.get(0)?, serde_json::from_str(&a).unwrap_or_default()))
    })
    .map(|r| r.flatten().collect())
    .unwrap_or_default()
}

pub fn open_asks(state: &State) -> Vec<Ask> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) = state
        .conn()
        .prepare("SELECT id, text, action, conversation FROM decide_asks WHERE status = 'open' ORDER BY id")
    else {
        return Vec::new();
    };
    st.query_map([], |r| {
        let action: String = r.get(2)?;
        Ok(Ask {
            id: r.get(0)?,
            text: r.get(1)?,
            action: serde_json::from_str(&action).unwrap_or_default(),
            #[cfg(test)]
            conversation: r.get(3)?,
        })
    })
    .map(|r| r.flatten().collect())
    .unwrap_or_default()
}

pub fn answer(state: &State, id: i64, yes: bool) -> Result<Option<Ask>> {
    ensure(state)?;
    let ask = open_asks(state).into_iter().find(|a| a.id == id);
    if ask.is_some() {
        state
            .conn()
            .execute("UPDATE decide_asks SET status = ?2 WHERE id = ?1", params![id, if yes { "yes" } else { "no" }])?;
    }
    Ok(ask)
}

/// A verdict on a possible action.
#[derive(Clone, Debug, Default)]
pub struct Verdict {
    pub fp: String,
    pub job: String,
    pub question: String,
    /// applying, applied, failed, rolled_back, interrupted, asked, refused, undone,
    /// left, dry, moot, expired
    pub status: String,
    /// model, or answer (a yes or no to a question pg asked)
    pub by: String,
    pub sure: f64,
    /// What the answer was given on (a hash of the input): a left action
    /// is decided again only when it changed.
    pub seen: String,
    pub ask: Option<i64>,
    pub target: String,
    pub action: String,
    /// The input and the question, kept for the labels (tests of the model).
    pub input: String,
    pub instructions: String,
    /// Why, as code put it together (the evidence, the answers, the line).
    pub reason: String,
    /// The reviewer's or the second check's answer (-1: none).
    pub second: f64,
    /// The actual worker, not the configured alias.
    pub worker_model: String,
    /// A versioned model/account/action scope, excluding the question
    /// already stored on the row.
    pub calibration: String,
    pub at: i64,
}

pub fn verdict(state: &State, fp: &str) -> Option<Verdict> {
    ensure(state).ok()?;
    state
        .conn()
        .query_row(
            "SELECT fp, job, question, status, by, sure, seen, ask, target, action, at, reason, second, worker_model, calibration FROM decide_ledger WHERE fp = ?1",
            [fp],
            |r| {
                Ok(Verdict {
                    fp: r.get(0)?,
                    job: r.get(1)?,
                    question: r.get(2)?,
                    status: r.get(3)?,
                    by: r.get(4)?,
                    sure: r.get(5)?,
                    seen: r.get(6)?,
                    ask: r.get(7)?,
                    target: r.get(8)?,
                    action: r.get(9)?,
                    at: r.get(10)?,
                    reason: r.get(11)?,
                    second: r.get(12)?,
                    worker_model: r.get(13)?,
                    calibration: r.get(14)?,
                    ..Default::default()
                })
            },
        )
        .optional()
        .ok()
        .flatten()
}

/// Writes a verdict (replacing the one there). The input is kept only for
/// what can teach pg something (applied, asked).
pub fn set_verdict(state: &State, v: &Verdict) -> Result<()> {
    ensure(state)?;
    let keep = matches!(v.status.as_str(), "applying" | "applied" | "asked");
    let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    state.conn().execute(
        "INSERT INTO decide_ledger(fp, at, job, question, status, by, sure, seen, ask, target, action, input, instructions, reason, second, worker_model, calibration)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT(fp) DO UPDATE SET at = ?2, job = ?3, question = ?4, status = ?5, by = ?6, sure = ?7, seen = ?8,
           ask = ?9, target = ?10, action = ?11,
           input = CASE WHEN ?12 = '' THEN input ELSE ?12 END,
           instructions = CASE WHEN ?13 = '' THEN instructions ELSE ?13 END,
           reason = ?14, second = ?15, worker_model = ?16, calibration = ?17",
        params![
            v.fp,
            now(),
            v.job,
            v.question,
            v.status,
            if v.by.is_empty() { "model" } else { v.by.as_str() },
            v.sure,
            v.seen,
            v.ask,
            v.target,
            v.action,
            if keep { cut(&v.input, 12_000) } else { String::new() },
            if keep { v.instructions.clone() } else { String::new() },
            v.reason,
            v.second,
            v.worker_model,
            v.calibration,
        ],
    )?;
    Ok(())
}

/// A verdict's status changed (an answer, an undo); `by` when given.
pub fn mark_verdict(state: &State, fp: &str, status: &str, by: Option<&str>) -> Result<()> {
    ensure(state)?;
    match by {
        Some(b) => state.conn().execute(
            "UPDATE decide_ledger SET status = ?2, by = ?3, at = ?4 WHERE fp = ?1",
            params![fp, status, b, now()],
        )?,
        None => state
            .conn()
            .execute("UPDATE decide_ledger SET status = ?2, at = ?3 WHERE fp = ?1", params![fp, status, now()])?,
    };
    Ok(())
}

/// The verdict of a question pg asked.
pub fn verdict_of_ask(state: &State, ask: i64) -> Option<String> {
    ensure(state).ok()?;
    state.conn().query_row("SELECT fp FROM decide_ledger WHERE ask = ?1", [ask], |r| r.get(0)).optional().ok().flatten()
}

/// What can be learnt about a question since a time: what the model did by
/// itself and what of it was taken back; the questions pg asked at 0.8 or
/// more and answered yes or no.
#[derive(Debug, Default, PartialEq)]
pub struct Labels {
    pub applied: i64,
    pub undone: i64,
    pub yes: i64,
    pub no: i64,
}

fn count(state: &State, sql: &str, a: &str, since: i64) -> i64 {
    state.conn().query_row(sql, params![a, since], |r| r.get(0)).unwrap_or(0)
}

pub fn labels(state: &State, question: &str, scope: &str, since: i64) -> Labels {
    if scope.is_empty() || ensure(state).is_err() {
        return Labels::default();
    }
    let q = |cond: &str| {
        state.conn().query_row(
            &format!("SELECT COUNT(*) FROM decide_ledger WHERE question = ?1 AND at >= ?2 AND calibration = ?3 AND {cond}"),
            params![question, since, scope],
            |r| r.get(0),
        ).unwrap_or(0)
    };
    Labels {
        applied: q("by = 'model' AND status IN ('applied', 'undone')"),
        undone: q("by = 'model' AND status = 'undone'"),
        yes: q("by = 'answer' AND status IN ('applied', 'undone') AND sure >= 0.8"),
        no: q("status = 'refused' AND by = 'answer' AND sure >= 0.8"),
    }
}

/// The same for a kind of work (the fuse).
pub fn job_labels(state: &State, job: &str, since: i64) -> Labels {
    if ensure(state).is_err() {
        return Labels::default();
    }
    let q = |cond: &str| {
        count(state, &format!("SELECT COUNT(*) FROM decide_ledger WHERE job = ?1 AND at >= ?2 AND {cond}"), job, since)
    };
    Labels {
        applied: q("by = 'model' AND status IN ('applied', 'undone')"),
        undone: q("by = 'model' AND status = 'undone'"),
        yes: q("by = 'answer' AND status IN ('applied', 'undone')"),
        no: q("status = 'refused'"),
    }
}

/// What the model did by itself since a time (the day's limit).
pub fn applied_since(state: &State, since: i64) -> i64 {
    if ensure(state).is_err() {
        return 0;
    }
    state
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM decide_ledger WHERE by = 'model' AND status IN ('applying', 'applied', 'undone', 'interrupted') AND at >= ?1",
            [since],
            |r| r.get(0),
        )
        .unwrap_or(0)
}

/// Verdicts with a status since a time: (fp, action, at).
pub fn with_status(state: &State, status: &str, since: i64) -> Vec<(String, String, i64)> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) =
        state.conn().prepare("SELECT fp, action, at FROM decide_ledger WHERE status = ?1 AND at >= ?2 ORDER BY at")
    else {
        return Vec::new();
    };
    st.query_map(params![status, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map(|r| r.flatten().collect())
        .unwrap_or_default()
}

/// Bind a staged row to its first verified reviewer without renewing its
/// age or touching a verdict that another command already changed.
pub(super) fn bind_reviewer(state: &State, fp: &str, before: &str, after: &str) -> Result<bool> {
    ensure(state)?;
    Ok(state.conn().execute(
        "UPDATE decide_ledger SET action = ?3 WHERE fp = ?1 AND action = ?2 AND status = 'staged'",
        params![fp, before, after],
    )? == 1)
}

/// What each kind of work did since a time: (job, applied by itself, taken
/// back, asked and waiting, answered yes, answered no).
pub fn accuracy(state: &State, since: i64) -> Vec<(String, i64, i64, i64, i64, i64)> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) = state.conn().prepare(
        "SELECT job,
           SUM(by = 'model' AND status IN ('applied', 'undone')),
           SUM(by = 'model' AND status = 'undone'),
           SUM(status = 'asked'),
           SUM(by = 'answer' AND status IN ('applied', 'undone')),
           SUM(status = 'refused')
         FROM decide_ledger WHERE at >= ?1 GROUP BY job ORDER BY job",
    ) else {
        return Vec::new();
    };
    st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
        .map(|r| r.flatten().collect())
        .unwrap_or_default()
}

/// The newest labels with what they were judged on (the weekly test):
/// (question as sent, input, the answer pg acted on, whether it was right).
/// Reuse only write-origin labels: old mixed checkouts carry no durable
/// proof that their Git and memory inputs met the current source boundary.
pub fn recent_labels(state: &State, n: usize) -> Vec<(serde_json::Value, String, String, bool)> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) = state.conn().prepare(
        "SELECT instructions, input, action, status FROM decide_ledger
         WHERE input != '' AND instructions != '' AND by IN ('model', 'answer') AND status IN ('applied', 'undone', 'refused')
         AND job IN ('sort', 'scan')
         ORDER BY at DESC LIMIT ?1",
    ) else {
        return Vec::new();
    };
    st.query_map([n as i64], |r| {
        let q: String = r.get(0)?;
        let action: String = r.get(2)?;
        let status: String = r.get(3)?;
        let action: serde_json::Value = serde_json::from_str(&action).unwrap_or_default();
        Ok((
            serde_json::from_str(&q).unwrap_or_default(),
            r.get::<_, String>(1)?,
            action["answer"].as_str().unwrap_or("yes").to_string(),
            status == "applied",
        ))
    })
    .map(|r| r.flatten().collect())
    .unwrap_or_default()
}

/// The labelled answers, for measuring a model or a question again
/// (bench/decide): the question, the input, and what was right.
pub fn label_rows(state: &State) -> Vec<serde_json::Value> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) = state.conn().prepare(
        "SELECT job, question, instructions, input, status, by, sure, action FROM decide_ledger
         WHERE input != '' AND status IN ('applied', 'undone', 'refused')",
    ) else {
        return Vec::new();
    };
    st.query_map([], |r| {
        let status: String = r.get(4)?;
        let by: String = r.get(5)?;
        // applied by the model and kept, or a yes: right; taken back or a no: wrong
        let right = status == "applied";
        let asked: serde_json::Value = serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default();
        let action: serde_json::Value = serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default();
        Ok(serde_json::json!({
            "job": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?,
            "question": asked, "input": r.get::<_, String>(3)?, "answer": action["answer"],
            "right": right, "by": by, "sure": r.get::<_, f64>(6)?,
        }))
    })
    .map(|r| r.flatten().collect())
    .unwrap_or_default()
}

/// A label from an agent's own work (a step ticked, a decision superseded
/// by hand): what pg's verdict on the same action was, and whether it was
/// right. No one was asked.
pub fn work_label(state: &State, v: &Verdict, right: bool) -> Result<()> {
    ensure(state)?;
    state.conn().execute(
        "INSERT OR REPLACE INTO decide_work(fp, at, question, sure, right, calibration) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![v.fp, now(), v.question, v.sure, right as i64, v.calibration],
    )?;
    Ok(())
}

/// Every label of a kind of question since a time: (how sure the model
/// was, whether acting would have been right). From what it did and what
/// was taken back, the answers given with a reason, and the agents' work.
pub fn samples(state: &State, question: &str, scope: &str, since: i64) -> Vec<(f64, bool)> {
    if scope.is_empty() || ensure(state).is_err() {
        return Vec::new();
    }
    let mut out: Vec<(f64, bool)> = Vec::new();
    let mut take = |sql: &str| {
        if let Ok(mut st) = state.conn().prepare(sql) {
            out.extend(
                st.query_map(params![question, since, scope], |r| Ok((r.get::<_, f64>(0)?, r.get::<_, i64>(1)? != 0)))
                    .map(|r| r.flatten().collect::<Vec<_>>())
                    .unwrap_or_default(),
            );
        }
    };
    take(
        "SELECT sure, status = 'applied' FROM decide_ledger
         WHERE question = ?1 AND at >= ?2 AND calibration = ?3 AND by IN ('model', 'answer') AND status IN ('applied', 'undone', 'refused')",
    );
    take("SELECT sure, right FROM decide_work WHERE question = ?1 AND at >= ?2 AND calibration = ?3");
    out
}

/// Answers given lately to the same questions on the same input.
pub fn cached(state: &State, key: &str, since: i64) -> Option<String> {
    ensure(state).ok()?;
    state
        .conn()
        .query_row("SELECT answers FROM decide_cache WHERE key = ?1 AND at >= ?2", params![key, since], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
}

pub fn cache(state: &State, key: &str, answers: &str) -> Result<()> {
    ensure(state)?;
    state.conn().execute(
        "INSERT OR REPLACE INTO decide_cache(key, at, answers) VALUES (?1, ?2, ?3)",
        params![key, now(), answers],
    )?;
    // a week's answers kept at most
    state.conn().execute("DELETE FROM decide_cache WHERE at < ?1", [now() - 7 * 86_400])?;
    Ok(())
}

/// A commit of the linked code, seen once.
pub fn commit_seen(state: &State, hash: &str) -> Result<bool> {
    ensure(state)?;
    Ok(state.conn().query_row("SELECT EXISTS(SELECT 1 FROM decide_commits WHERE hash = ?1)", [hash], |r| r.get(0))?)
}

pub fn add_commit(state: &State, hash: &str, at: i64, subject: &str, folder: &str) -> Result<bool> {
    ensure(state)?;
    let n = state.conn().execute(
        "INSERT OR IGNORE INTO decide_commits(hash, at, subject, folder) VALUES (?1, ?2, ?3, ?4)",
        params![hash, at, subject, folder],
    )?;
    Ok(n > 0)
}

pub fn link(state: &State, hash: &str, reference: &str) -> Result<()> {
    ensure(state)?;
    state.conn().execute("INSERT OR IGNORE INTO decide_links(hash, ref) VALUES (?1, ?2)", params![hash, reference])?;
    Ok(())
}

/// The commits tied to a record or note, newest first: (at, hash, subject).
pub fn commits_of(state: &State, reference: &str, limit: usize) -> Vec<(i64, String, String)> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) = state.conn().prepare(
        "SELECT c.at, c.hash, c.subject FROM decide_links l JOIN decide_commits c ON c.hash = l.hash
         WHERE l.ref = ?1 ORDER BY c.at DESC LIMIT ?2",
    ) else {
        return Vec::new();
    };
    st.query_map(params![reference, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map(|r| r.flatten().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod review_samples {
    use super::*;

    #[test]
    fn replay_uses_only_unambiguous_currently_allowed_sources() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = crate::project::Home { root: tmp.path().into() };
        let project = home.create_project("label-fixture")?;
        let state = State::open(&project)?;
        for (job, input) in [
            ("sort", "Explicit note sorting fixture"),
            ("code", "Scoped source fixture"),
            ("tidy", "Unclassified maintenance fixture"),
            ("listen", "Retired listener fixture"),
        ] {
            set_verdict(
                &state,
                &Verdict {
                    fp: job.into(),
                    job: job.into(),
                    status: "applied".into(),
                    input: input.into(),
                    action: r#"{"answer":"yes"}"#.into(),
                    instructions: r#"{"type":"noul","instructions":"Fixture"}"#.into(),
                    ..Default::default()
                },
            )?;
        }
        let inputs: std::collections::BTreeSet<_> =
            recent_labels(&state, 12).into_iter().map(|(_, input, _, _)| input).collect();
        assert_eq!(inputs, ["Explicit note sorting fixture".into()].into());
        Ok(())
    }
}

#[cfg(test)]
mod observed_metrics {
    use super::*;

    #[test]
    fn meter_keeps_models_roles_and_configuration_scopes_separate() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = crate::project::Home { root: tmp.path().into() };
        let project = home.create_project("meter-fixture")?;
        let state = State::open(&project)?;
        observe_reply(&state, "mock-a", "decision-two", "worker", 11, 30)?;
        observe_reply(&state, "mock-a", "decision-two", "worker", 19, 70)?;
        observe_reply(&state, "mock-a", "decision-two", "reviewer", 7, 12)?;
        observe_reply(&state, "mock-b", "decision-two", "worker", 100, 110)?;
        let a = meters(&state, "mock-a");
        assert_eq!(a.len(), 2);
        assert_eq!(
            a[0],
            Meter { model: "decision-two".into(), role: "worker".into(), calls: 2, tokens: 30, mean_ms: 50 }
        );
        assert_eq!(
            a[1],
            Meter { model: "decision-two".into(), role: "reviewer".into(), calls: 1, tokens: 7, mean_ms: 12 }
        );
        assert_eq!(meters(&state, "mock-b")[0].tokens, 100);
        assert!(meters(&state, "unused").is_empty());
        Ok(())
    }
}
