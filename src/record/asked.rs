//! How the user asks for a record, in their own words and language: "the
//! disk is full" for the rule about build folders. A message is far from the
//! record it calls for ("what colour was it" and "the accent is a muted
//! blue") and close to such a sentence. Kept in the note's properties, never
//! shown: searched, by meaning and by words.
//!
//! ```text
//! asked: [the disk is full, builds take too much room]      a note, a decision, an error
//! asked_r5: [...]                                           a rule, in rules.md
//! ```

use crate::note::{Kind, Note, Value};
use crate::output::one_line;

/// Kept for a record at most, and characters of each.
pub const MOST: usize = 4;
const CHARS: usize = 120;

fn key(note: &Note, id: &str) -> String {
    if note.kind() == Kind::Rule { format!("asked_{id}") } else { "asked".into() }
}

/// (record, question) for everything in a note; `path`: what a note without
/// an id is known by.
pub fn of(note: &Note, path: &str) -> Vec<(String, String)> {
    if note.kind() != Kind::Rule {
        let id = note.id().unwrap_or(path).to_string();
        return note.props.list("asked").into_iter().map(|q| (id.clone(), q)).collect();
    }
    let rules = note.body.lines().filter_map(crate::note::rule_line);
    rules.flat_map(|(id, _)| note.props.list(&key(note, id)).into_iter().map(|q| (id.to_string(), q))).collect()
}

/// Keeps questions with a record, the new ones first. Whether any is new.
pub fn add(note: &mut Note, id: &str, questions: &[String]) -> bool {
    let key = key(note, id);
    let had = note.props.list(&key);
    let mut all: Vec<String> = Vec::new();
    for q in questions.iter().map(|q| one_line(q.trim(), CHARS)).chain(had.iter().cloned()) {
        if !q.is_empty() && !all.iter().any(|a| super::same_words(a, &q)) {
            all.push(q);
        }
    }
    all.truncate(MOST);
    if all == had {
        return false;
    }
    note.props.set(&key, Value::List(all));
    true
}

/// The questions of rules that are no longer there, taken out.
pub fn tidy(note: &mut Note) {
    let there: Vec<String> =
        note.body.lines().filter_map(crate::note::rule_line).map(|(id, _)| format!("asked_{id}")).collect();
    let gone: Vec<String> = note
        .props
        .iter()
        .map(|(k, _)| k.to_string())
        .filter(|k| k.starts_with("asked_r") && !there.contains(k))
        .collect();
    gone.iter().for_each(|k| note.props.remove(k));
}
