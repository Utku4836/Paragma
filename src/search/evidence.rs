//! Evidence of what the local search actually returned. Rank support does
//! not verify source claims, resolve conflicts, or assert that a note was read.
use super::Hit;
use crate::note::Kind;

pub struct Evidence<'a> {
    pub project: &'a str,
    pub origin: Option<&'static str>,
    pub date: Option<&'a str>,
    pub status: &'static str,
    pub matched_by: &'static str,
    pub support: &'static str,
}

impl<'a> Evidence<'a> {
    pub fn from_hit(project: &'a str, hit: &'a Hit) -> Self {
        let props = hit.props.as_ref();
        let origin = match props.and_then(|p| p["from"].as_str()) {
            Some("the user") => Some("the user"),
            Some("a web page") => Some("a web page"),
            Some("a tool's output") => Some("a tool's output"),
            Some(crate::record::STEERS) => Some(crate::record::STEERS),
            _ if hit.kind == Kind::Rule => crate::record::rule_source(&hit.text),
            _ => None,
        };
        let date = props.and_then(|p| p["date"].as_str()).filter(|d| {
            d.len() == 10 && crate::output::parse_date(d).is_some_and(|sec| crate::output::date(sec) == *d)
        });
        Self {
            project,
            origin,
            date,
            // The index defaults its sort status to active even when a
            // record declares no status. Do not expose that as evidence.
            status: if hit.status == super::RecordStatus::Active && props.and_then(|p| p["status"].as_str()).is_none() {
                "unmarked"
            } else {
                hit.status.label()
            },
            matched_by: hit.signal.label(),
            support: hit.signal.support(),
        }
    }

    pub fn line(&self, id: &str) -> String {
        format!(
            "  {id} evidence: {} · {} · {} · {} · {}",
            self.project,
            self.date.unwrap_or("undated"),
            self.status,
            self.origin.unwrap_or("local project note"),
            self.matched_by
        )
    }

    pub fn record(&self, hit: &Hit) -> serde_json::Value {
        serde_json::json!({
            "id": hit.id, "project": self.project, "kind": hit.kind.as_str(), "path": hit.path,
            "evidence": {
                "heading": (!hit.heading.is_empty()).then_some(&hit.heading),
                "origin": self.origin, "record_date": self.date, "status": self.status,
                "matched_by": self.matched_by, "rank_support": self.support
            }
        })
    }
}

/// Flag limited, same-project same-subject decisions. Do not guess that
/// the newer one takes precedence; the owner may have chosen separate scopes.
pub fn possible_conflicts<'a>(shown: impl Iterator<Item = (&'a String, &'a Hit)>) -> Vec<(&'a str, &'a str, &'a str)> {
    let mut candidates: Vec<(&str, &Hit, Vec<String>, &str)> = Vec::new();
    for (project, hit) in shown.filter(|(_, h)| h.kind == Kind::Decision && h.status.is_current()) {
        let Some(statement) = hit.decision.as_deref() else { continue };
        if candidates.iter().any(|(p, h, _, _)| *p == project && h.id == hit.id) {
            continue;
        }
        let topic = hit.props.as_ref().and_then(|p| p["title"].as_str()).unwrap_or("");
        let topic = crate::record::words(topic).into_iter().filter(|w| w.chars().any(char::is_alphabetic)).collect();
        candidates.push((project, hit, topic, statement));
        if candidates.len() == 12 {
            break;
        }
    }
    let mut out = Vec::new();
    for (i, (scope, left, topic, text)) in candidates.iter().enumerate() {
        for (_, right, other_topic, other_text) in candidates[i + 1..].iter().filter(|(p, _, _, _)| p == scope) {
            let shared = topic.iter().filter(|w| other_topic.contains(w)).count();
            let same_subject = shared >= 3 && shared * 5 >= topic.len().max(other_topic.len()) * 4;
            if same_subject && crate::record::contradicts(text, other_text) {
                out.push((*scope, left.id.as_str(), right.id.as_str()));
                if out.len() == 3 {
                    return out;
                }
            }
        }
    }
    out
}
