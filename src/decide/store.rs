//! The autonomous mode's tables in the project's `state.db`, made when
//! first needed (older pg leave them alone):
//!
//! - `decide_jobs`: work waiting for the model (the queue);
//! - `decide_log`: every answer and what pg did with it (applied, would
//!   have done in dry mode, asked, left) — the weekly report and the
//!   calibration are read from it;
//! - `decide_asks`: what pg was not sure of and asks, until answered.

use crate::output::now;
use crate::state::State;
use anyhow::Result;
use rusqlite::{OptionalExtension, params};

pub fn ensure(state: &State) -> Result<()> {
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
             text TEXT NOT NULL, action TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open');",
    )?;
    Ok(())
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
    let there: Option<i64> = state
        .conn()
        .query_row("SELECT id FROM decide_jobs WHERE job = ?1 AND payload = ?2", params![job, text], |r| r.get(0))
        .optional()?;
    if there.is_none() {
        state
            .conn()
            .execute("INSERT INTO decide_jobs(job, payload, at) VALUES (?1, ?2, ?3)", params![job, text, now()])?;
    }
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
        "SELECT at, action, target, sure, status FROM decide_log WHERE at >= ?1 AND status IN ('applied', 'dry', 'asked')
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
}

/// Keeps a question pg was not sure of; the same text once.
pub fn ask(state: &State, conversation: &str, text: &str, action: &serde_json::Value) -> Result<()> {
    ensure(state)?;
    let there: Option<i64> =
        state.conn().query_row("SELECT id FROM decide_asks WHERE text = ?1", [text], |r| r.get(0)).optional()?;
    if there.is_none() {
        state.conn().execute(
            "INSERT INTO decide_asks(at, conversation, text, action) VALUES (?1, ?2, ?3, ?4)",
            params![now(), conversation, text, action.to_string()],
        )?;
    }
    Ok(())
}

pub fn open_asks(state: &State) -> Vec<Ask> {
    if ensure(state).is_err() {
        return Vec::new();
    }
    let Ok(mut st) = state.conn().prepare("SELECT id, text, action FROM decide_asks WHERE status = 'open' ORDER BY id")
    else {
        return Vec::new();
    };
    st.query_map([], |r| {
        let action: String = r.get(2)?;
        Ok(Ask { id: r.get(0)?, text: r.get(1)?, action: serde_json::from_str(&action).unwrap_or_default() })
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

/// How often what was done for a question was taken back lately:
/// (applied, undone) in the last 30 days.
pub fn undone(state: &State, question: &str) -> (i64, i64) {
    if ensure(state).is_err() {
        return (0, 0);
    }
    let since = now() - 30 * 86_400;
    let count = |status: &str| -> i64 {
        state
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM decide_log WHERE question = ?1 AND status = ?2 AND at >= ?3",
                params![question, status, since],
                |r| r.get(0),
            )
            .unwrap_or(0)
    };
    (count("applied"), count("undone"))
}
