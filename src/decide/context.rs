//! The right context for each message of the user (the UserPromptSubmit
//! hook): pg's search finds candidates, and so do the rules and the newest
//! decisions in force (search matches words: a message in Turkish does not
//! find notes written in English, the model reads both); the model says
//! which of them the message needs; nothing for a message that only says
//! "ok". Each note once a conversation. A hook must not hold the agent up: a
//! few seconds at most, and nothing when the model does not answer in time.

use super::{Tend, questions as q};
use crate::index::Index;
use crate::note::Kind;
use crate::output::{clip, one_line};
use crate::project::{Home, Project};
use crate::state::State;

/// Most notes given with a message.
const GIVEN: usize = 4;
/// Candidates search finds.
const CANDIDATES: usize = 6;
/// Rules and newest decisions asked about besides what search found.
const RULES: usize = 25;
const DECISIONS: usize = 10;
/// Seconds the model may take.
const WAIT: u32 = 4;
/// At least this sure a note helps.
const HELPS: f64 = 0.7;

/// A candidate: id, kind, text.
struct Item {
    id: String,
    kind: Kind,
    text: String,
}

pub fn for_message(home: &Home, project: &Project, message: &str) -> Option<String> {
    let t = Tend::new(home, project).ok()??;
    if !t.may("context", "conversations") || message.trim().is_empty() {
        return None;
    }
    let index = Index::open(project).ok()?;
    let state = State::open(project).ok()?;
    let since = crate::output::now() - 12 * 3600;
    let fresh = |id: &str, path: &str| {
        let props = index.props_at(path);
        !state.shown_to_me(id, since).unwrap_or(false)
            && !props["from"].as_str().is_some_and(crate::record::outside)
            && !matches!(props["status"].as_str(), Some("superseded" | "archived" | "stale"))
    };
    let mut items: Vec<Item> = Vec::new();
    for h in crate::search::find(&index, message).ok()? {
        if items.len() >= CANDIDATES {
            break;
        }
        if matches!(h.kind, Kind::Rule | Kind::Decision | Kind::Error | Kind::Note)
            && h.status.is_current()
            && fresh(&h.id, &h.path)
        {
            items.push(Item { id: h.id, kind: h.kind, text: h.text });
        }
    }
    // what search cannot find in another language: the rules, the newest decisions
    let number = |id: &str| id.trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<u64>().unwrap_or(0);
    for (kind, most) in [(Kind::Rule, RULES), (Kind::Decision, DECISIONS)] {
        let mut pieces = index.pieces_of(kind).unwrap_or_default();
        pieces.sort_by_key(|p| std::cmp::Reverse(number(&p.id)));
        let mut added = 0;
        for p in pieces {
            if added >= most {
                break;
            }
            if items.iter().any(|i| i.id == p.id) || !fresh(&p.id, &p.path) {
                continue;
            }
            items.push(Item { id: p.id, kind, text: p.text });
            added += 1;
        }
    }
    if items.is_empty() {
        return None;
    }
    let mut input = format!("The user's message to the coding agent:\n{}\n\n", clip(message, 2000));
    for (i, h) in items.iter().enumerate() {
        input.push_str(&format!("Item {} ({}):\n{}\n\n", i + 1, h.id, clip(&h.text, 400)));
    }
    let mut qs = vec![q::only_ack("ack")];
    qs.extend((1..=items.len()).map(|i| q::helps(&format!("h{i}"), i)));
    let answers = t.ask_as(&t.settings, &t.key, &input, &qs, super::Request::Hook(WAIT)).ok()?;
    if answers.get("ack").is_some_and(|a| a.yes() >= t.settings.act) {
        return None;
    }
    let mut chosen: Vec<(&Item, f64)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, h)| answers.get(&format!("h{}", i + 1)).map(|a| (h, a.yes())))
        .filter(|(_, p)| *p >= HELPS)
        .collect();
    chosen.sort_by(|a, b| b.1.total_cmp(&a.1));
    chosen.truncate(GIVEN);
    if chosen.is_empty() {
        return None;
    }
    let _ = state.shown(&chosen.iter().map(|(h, _)| h.id.clone()).collect::<Vec<_>>());
    for (h, p) in &chosen {
        t.note("context", "helps", *p, "yes", &h.id, "said");
    }
    let lines: Vec<String> = chosen
        .iter()
        .map(|(h, _)| format!("- {} ({}): {} (pg read {})", h.id, h.kind.as_str(), one_line(&h.text, 300), h.id))
        .collect();
    Some(format!("from memory, for this message:\n{}", lines.join("\n")))
}
