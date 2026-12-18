//! Shared ordinary-record boundary for authenticated ingress, exported
//! files and local application. A work brief is a separate derived view;
//! instructions, role metadata and controls never travel as replica files.
use super::store::path_key;
use crate::{
    note::Note,
    project::personal::{Origin, Personal, Preference},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

pub const BRIEF: &str = "paragma-work-brief.md";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Area {
    Project,
    User,
}

pub fn ordinary_path(path: &str, area: Area) -> Result<()> {
    let key = path_key(path)?;
    if area == Area::User {
        return user_id(path).map(|_| ());
    }
    ensure!(key != BRIEF, "a work brief is uploaded separately, never as a note");
    for part in key.split('/') {
        ensure!(
            !matches!(part, "skills" | "transcripts" | "instructions" | "hooks" | "user")
                && !part.ends_with("-skills")
                && !part.ends_with("-archive"),
            "this folder does not contain ordinary replicated notes"
        );
    }
    let file = key.rsplit('/').next().unwrap_or_default();
    ensure!(
        !matches!(
            file,
            "project.md"
                | "rules.md"
                | "rules-replaced.md"
                | "core.md"
                | "next.md"
                | "skill.md"
                | "agents.md"
                | "claude.md"
                | "gemini.md"
                | "copilot-instructions.md"
                | "instructions.md"
                | "preferences.md"
                | "user.md"
        ),
        "control and instruction files are not ordinary notes"
    );
    Ok(())
}

pub fn user_id(path: &str) -> Result<u64> {
    let id = path
        .strip_prefix("notes/p")
        .and_then(|s| s.strip_suffix(".md"))
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|id| *id > 0)
        .context("invalid User note path")?;
    ensure!(path == format!("notes/p{id}.md"), "invalid User note ID spelling");
    Ok(id)
}

pub fn ordinary(path: &str, text: &str, area: Area) -> Result<()> {
    ordinary_path(path, area)?;
    match area {
        Area::Project => {
            let note = Note::parse(text);
            if let Some(ty) = note.props.get("type") {
                ensure!(
                    matches!(ty,crate::note::Value::Text(s) if s.trim().eq_ignore_ascii_case("note")),
                    "only ordinary Project notes replicate as files"
                );
            }
            ensure!(
                crate::project::attach::cards(&note).is_empty(),
                "attachment references are not part of ordinary note replication"
            );
            ensure!(
                !text.trim_start_matches('\u{feff}').starts_with("<!-- paragma:remote-user"),
                "owner records cannot enter project memory"
            );
            Ok(())
        }
        Area::User => read_user(path, text).map(|_| ()),
    }
}

pub fn read_user(path: &str, text: &str) -> Result<Preference> {
    let id = user_id(path)?;
    let rest = text.strip_prefix("<!-- paragma:remote-user 1 -->\n").context("invalid owner note format")?;
    let record: Preference = serde_json::from_str(rest)?;
    ensure!(record.id == id, "owner note ID does not match its path");
    let mut scope = Personal::default();
    scope.adopt_synced(record.clone())?;
    Ok(record)
}

pub fn encode_user(p: &Preference) -> Result<String> {
    Ok(format!("<!-- paragma:remote-user 1 -->\n{}", serde_json::to_string(p)?))
}

pub fn user_stated(path: &str, text: &str) -> Result<()> {
    ensure!(read_user(path, text)?.origin == Origin::Stated, "a remote user write requires a user-stated preference");
    Ok(())
}

/// Derived, typed, bounded read-only context, not a filesystem record.
/// Published only by an explicitly selected source device; read alongside
/// provenance and provider commit time, never as agent/system instructions.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Brief {
    pub goal: String,
    pub rules: Vec<String>,
    pub next: Vec<String>,
    pub decisions: Vec<Decision>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub reference: String,
    pub statement: String,
}

impl Brief {
    pub fn validate(&self) -> Result<()> {
        let field = |s: &str, max: usize| {
            ensure!(s.chars().count() <= max && !s.chars().any(char::is_control), "invalid work brief field");
            ensure!(
                crate::record::secrets::mask(s).1.is_empty(),
                "recognizable credentials are not allowed in a work brief"
            );
            Ok(())
        };
        ensure!(
            self.rules.len() <= 12 && self.next.len() <= 8 && self.decisions.len() <= 3,
            "work brief exceeds its bounds"
        );
        field(&self.goal, 500)?;
        for rule in &self.rules {
            field(rule, 260)?;
        }
        for step in &self.next {
            field(step, 360)?;
        }
        for decision in &self.decisions {
            field(&decision.reference, 96)?;
            field(&decision.statement, 460)?;
        }
        Ok(())
    }

    pub fn collect(project: &crate::project::Project, read: impl Fn(&str) -> Result<Option<String>>) -> Result<Self> {
        let plan = read(crate::project::plan::FILE)?.map(|s| Note::parse(&s)).unwrap_or_default();
        let goal = line(&crate::project::plan::goal(&plan), 500);
        let next = crate::project::plan::steps(&plan)
            .into_iter()
            .filter(crate::project::plan::Step::open)
            .take(8)
            .map(|s| line(&s.text, 360))
            .collect();
        let rules = read(crate::record::RULES_FILE)?
            .map(|text| {
                Note::parse(&text)
                    .body
                    .lines()
                    .filter_map(crate::note::rule_line)
                    .take(12)
                    .map(|(_, text)| line(text, 260))
                    .collect()
            })
            .unwrap_or_default();
        let mut decisions = Vec::new();
        let steps = crate::index::Index::open(project)?.notes_of(crate::note::Kind::Decision)?;
        for decided in steps {
            if let Some(text) = read(&decided.path)? {
                let note = Note::parse(&text);
                if note.kind() == crate::note::Kind::Decision
                    && crate::note::decision_is_current(
                        note.props.text("status"),
                        note.props.get("superseded_by").is_some(),
                    )
                {
                    let statement = note.section("Decision").unwrap_or_else(|| note.title());
                    if statement.trim().is_empty() {
                        continue;
                    }
                    let at = note.props.text("date").and_then(crate::output::parse_date).unwrap_or(0);
                    decisions.push((
                        at,
                        decided.path.clone(),
                        Decision {
                            reference: line(note.id().unwrap_or(&decided.path), 96),
                            statement: line(&statement, 460),
                        },
                    ));
                }
            }
        }
        decisions.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let brief = Self { goal, rules, next, decisions: decisions.into_iter().map(|(_, _, d)| d).take(3).collect() };
        brief.validate()?;
        Ok(brief)
    }
}

fn line(s: &str, limit: usize) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordinary_note_policy_keeps_document_types_separate() {
        ordinary("notes/quay.md", "# Quay\nRecord the depth.", Area::Project).unwrap();
        for (path, text) in [
            ("atlas-skills/reporting.md", "# Reporting"),
            ("project.md", "# Plan"),
            ("notes/decision.md", "---\ntype: decision\n---\n# Decision"),
        ] {
            assert!(ordinary(path, text, Area::Project).is_err());
        }
        let brief =
            Brief { goal: "Survey the harbor".into(), next: vec!["Read the quay marker".into()], ..Brief::default() };
        brief.validate().unwrap();
        assert!(ordinary(BRIEF, &serde_json::to_string(&brief).unwrap(), Area::Project).is_err());
    }
}
