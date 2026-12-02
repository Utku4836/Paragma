//! The right context for each message of the user (the UserPromptSubmit
//! hook): pg's search finds the candidates, the model says which of them
//! the message needs; nothing for a message that only says "ok". Each
//! note once a conversation. A hook must not hold the agent up: a few
//! seconds at most, and nothing when the model does not answer in time.

use super::{Tend, questions as q};
use crate::index::Index;
use crate::output::one_line;
use crate::project::{Home, Project};
use crate::state::State;

/// Most notes given with a message.
const GIVEN: usize = 4;
/// Candidates the model is asked about.
const CANDIDATES: usize = 6;
/// Seconds the model may take.
const WAIT: u32 = 4;
/// At least this sure a note helps.
const HELPS: f64 = 0.7;

pub fn for_message(home: &Home, project: &Project, message: &str) -> Option<String> {
    let t = Tend::new(home, project).ok()??;
    if !t.may("context", "conversations") || message.trim().is_empty() {
        return None;
    }
    let index = Index::open(project).ok()?;
    let state = State::open(project).ok()?;
    let since = crate::output::now() - 12 * 3600;
    let hits: Vec<crate::search::Hit> = crate::search::find(&index, message)
        .ok()?
        .into_iter()
        .filter(|h| !state.shown_to_me(&h.id, since).unwrap_or(false))
        .filter(|h| {
            matches!(
                h.kind,
                crate::note::Kind::Rule
                    | crate::note::Kind::Decision
                    | crate::note::Kind::Error
                    | crate::note::Kind::Note
            )
        })
        .filter(|h| {
            let props = index.props_at(&h.path);
            props["status"].as_str() != Some("superseded")
                && !props["from"].as_str().is_some_and(crate::record::outside)
        })
        .take(CANDIDATES)
        .collect();
    if hits.is_empty() {
        return None;
    }
    let mut input = format!("The user's message to the coding agent:\n{}\n\n", one_line(message, 2000));
    for (i, h) in hits.iter().enumerate() {
        input.push_str(&format!("Item {} ({}):\n{}\n\n", i + 1, h.id, one_line(&h.text, 800)));
    }
    let mut qs = vec![q::only_ack("ack")];
    qs.extend((1..=hits.len()).map(|i| q::helps(&format!("h{i}"), i)));
    let input = t.clean(&input);
    let reply = super::provider::ask_within(&t.settings, &t.key, &input, &qs, WAIT).ok()?;
    if reply.answers.get("ack").is_some_and(|a| a.yes() >= t.settings.act) {
        return None;
    }
    let mut chosen: Vec<(&crate::search::Hit, f64)> = hits
        .iter()
        .enumerate()
        .filter_map(|(i, h)| reply.answers.get(&format!("h{}", i + 1)).map(|a| (h, a.yes())))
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
