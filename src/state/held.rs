//! What a conversation was told or asked right before a command, on this
//! computer only and for every folder, linked or not: a rule is said once,
//! and one the owner is asked about first waits for their next message.

use crate::output::now;
use crate::project::Home;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FILE: &str = "held.json";
const DAYS: i64 = 30;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Held {
    at: i64,
    /// Messages of the user since something was held.
    messages: u64,
    /// A rule and its command -> the messages there were then.
    said: BTreeMap<String, u64>,
    /// Notes given in a folder of no project.
    given: std::collections::HashSet<String>,
}

type All = BTreeMap<String, Held>;

fn load(home: &Home) -> All {
    std::fs::read_to_string(home.root.join(FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn change<T>(home: &Home, conversation: &str, change: impl FnOnce(&mut Held) -> T) -> Result<T> {
    let lock = crate::safe::lock_file(&home.root.join("held.lock"))?;
    lock.lock()?;
    let mut all = load(home);
    all.retain(|_, h| now() - h.at < DAYS * 86_400);
    let one = all.entry(name(conversation)).or_default();
    one.at = now();
    let done = change(one);
    crate::safe::write(&home.root.join(FILE), serde_json::to_string(&all)?.as_bytes())?;
    Ok(done)
}

fn name(conversation: &str) -> String {
    crate::project::files::digest(conversation.as_bytes())
}

/// The user wrote: what waited for their word may go on.
pub fn message(home: &Home, conversation: &str) -> Result<()> {
    if load(home).get(&name(conversation)).is_some_and(|h| !h.said.is_empty()) {
        change(home, conversation, |h| h.messages += 1)?;
    }
    Ok(())
}

/// Whether `rule` is to be said now, the first time in this conversation.
pub fn first(home: &Home, conversation: &str, rule: &str) -> Result<bool> {
    if load(home).get(&name(conversation)).is_some_and(|h| h.said.contains_key(rule)) {
        return Ok(false);
    }
    change(home, conversation, |h| h.said.insert(rule.to_string(), h.messages).is_none())
}

/// Whether a command the owner is asked about waits: until they wrote after
/// it was held, and again when they have written something else since.
pub fn waits(home: &Home, conversation: &str, rule: &str) -> Result<bool> {
    change(home, conversation, |h| {
        if h.said.get(rule).is_some_and(|then| h.messages == then + 1) {
            return false;
        }
        h.said.insert(rule.to_string(), h.messages);
        true
    })
}

/// The notes this conversation was given in a folder of no project.
pub fn given(home: &Home, conversation: &str) -> std::collections::HashSet<String> {
    load(home).remove(&name(conversation)).map(|h| h.given).unwrap_or_default()
}

pub fn give(home: &Home, conversation: &str, ids: &[String]) -> Result<()> {
    change(home, conversation, |h| h.given.extend(ids.iter().cloned()))
}
