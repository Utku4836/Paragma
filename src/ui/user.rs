//! Explicit owner-local User view. This view sends no note material to project
//! state, sync, providers, usage logs or search.
use super::app::{Act, App, Ask, Focus, Modal, Section};
use crate::output::{now, one_line};
use crate::project::personal::{DEFAULT_CATEGORY, Label, Origin, Personal, Preference, fold, recall};

#[derive(Default)]
pub struct View {
    pub active: bool,
    pub failed: bool,
    pub name: String,
    pub query: String,
    pub category: Option<String>,
    pub rows: Vec<Row>,
}

#[derive(Clone)]
pub enum Row {
    Category(String, usize),
    Note { id: u64, title: String, category: String, updated: i64, guess: bool },
}

/// Explain the current rules for one deliberately selected User note. No lookup,
/// message matching, vector cache, journal, clipboard or delivery receipt.
fn applicability(note: &Preference, settings: &crate::settings::Settings) -> Vec<String> {
    let mut lines = vec!["Owner-local User note, shared across this owner's projects.".into()];
    let private = note.category.split('/').next().is_some_and(|top| top.eq_ignore_ascii_case(recall::PRIVATE));
    if !settings.personal {
        lines.push("Personal recall is off in Settings.".into());
    } else if settings.mode == "manual" {
        lines.push("No automatic personal hints in manual mode.".into());
    }
    if private {
        lines.push("Private category: never offered unasked.".into());
    }
    if private || !settings.personal {
        // Explicit local User reads are independent of the automatic recall toggle.
        lines.push("Explicit local pg read --user still works.".into());
        return lines;
    }
    // Since 2.0.2, a local project search can also offer a relevant open
    // User note; personal=true gates this, not the automatic recall mode.
    if settings.mode == "manual" {
        lines.push("Relevant local project searches may still show it.".into());
        if note.origin == Origin::Stated {
            lines.push("Explicit pg open can still give this stated note.".into());
        } else {
            lines.push("Agent guess: not in the starting card or command rules.".into());
        }
        lines.push("Eligibility only, not evidence of delivery.".into());
        return lines;
    }
    if note.origin == Origin::Inferred {
        lines.push("Agent guess: eligible in a relevant message or local project search.".into());
        lines.push("Not in the starting card; never a command rule.".into());
    } else {
        lines.push("Stated: eligible for a fresh card, related message or local project search.".into());
        let words: Vec<_> = note
            .tags
            .iter()
            .filter_map(|tag| tag.strip_prefix(recall::BEFORE))
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .collect();
        if words.is_empty() {
            lines.push("No before-command pattern is configured.".into());
            if recall::has(note, recall::MUST) {
                lines.push("A must tag alone does not pause commands.".into());
            }
        } else {
            // Keep this non-scrolling choice bounded. Full stored tags are
            // available via explicit read, not this inspector's clipboard.
            let mut labels: Vec<_> = words.iter().take(2).map(|w| command_label(w)).collect();
            if words.len() > labels.len() {
                labels.push(format!("+{} more", words.len() - labels.len()));
            }
            lines.push(format!("Before-command tags: {}", labels.join(", ")));
            // recall::before matches ordered words WITHIN one command,
            // allowing gaps. Multiword patterns are valid. Flags and ASCII
            // punctuation other than '-' cannot match its command tokens.
            // Keep this conservative for Unicode lowercase expansions.
            let impossible = words
                .iter()
                .filter(|pattern| {
                    pattern
                        .split_whitespace()
                        .any(|w| w.starts_with('-') || w.chars().any(|c| c.is_ascii_punctuation() && c != '-'))
                })
                .count();
            if impossible == words.len() {
                lines.push("These patterns contain nonmatching flags or punctuation.".into());
            } else {
                if impossible > 0 {
                    lines.push("Some flags or punctuation won't match.".into());
                }
                lines.push("Ordered words within one command; gaps allowed.".into());
                lines.push("Text in payloads is not usually a command.".into());
                lines.push(
                    if recall::has(note, recall::MUST) {
                        "Matching Bash command: marked must; can pause once."
                    } else {
                        "Matching Bash command: reminder if supported by the client."
                    }
                    .into(),
                );
            }
        }
    }
    lines.push("Eligibility only, not evidence of delivery.".into());
    lines
}

/// Each preview word needs room for its ellipsis and following punctuation.
/// Limit cells as well as scalar count: a single wide character can occupy
/// more than two cells. The original tag still drives the actual rule.
fn command_label(word: &str) -> String {
    let mut preview: String = word.chars().take(18).collect();
    while ratatui::text::Line::from(preview.as_str()).width() > 18 {
        preview.pop();
    }
    if preview.len() < word.len() {
        preview.push('…');
    }
    preview
}

/// Choose reserves one row per supplied line, not per visually wrapped line.
/// Size this short, read-only card in terminal cells so a narrow window does
/// not accidentally hide the distinction between eligibility and delivery.
fn inspector_rows(lines: Vec<String>) -> Vec<String> {
    const CELLS: usize = 38;
    let mut rows = Vec::new();
    for line in lines {
        let mut row = String::new();
        let mut cells = 0;
        for word in line.split_whitespace() {
            let width = ratatui::text::Line::from(word).width();
            if !row.is_empty() && cells + 1 + width > CELLS {
                rows.push(std::mem::take(&mut row));
                cells = 0;
            }
            if !row.is_empty() {
                row.push(' ');
                cells += 1;
            }
            row.push_str(word);
            cells += width;
        }
        if !row.is_empty() {
            rows.push(row);
        }
    }
    rows
}

impl App {
    pub fn refresh_user(&mut self) {
        self.user.active = true;
        self.user.failed = false;
        self.user.rows.clear();
        let Ok(memory) = Personal::load(&self.home) else {
            self.user.failed = true;
            return;
        };
        self.user.name = memory.display_name;
        let words = plain(&self.user.query);
        let words: Vec<_> = words.split_whitespace().take(32).collect();
        if words.is_empty() && self.user.category.is_none() {
            for category in &memory.categories {
                let count = memory.records.iter().filter(|r| &r.category == category).count();
                if count > 0 {
                    self.user.rows.push(Row::Category(category.clone(), count));
                }
            }
        }
        let mut notes = memory.records;
        notes.sort_by_key(|r| std::cmp::Reverse((r.updated, r.id)));
        self.user.rows.extend(notes.into_iter().filter_map(|r| {
            if self.user.category.as_ref().is_some_and(|key| &r.category != key) {
                return None;
            }
            if !words.is_empty() {
                let body = plain(&format!(
                    "{} {} {} {}",
                    r.title.as_deref().unwrap_or(""),
                    r.category,
                    r.text,
                    r.tags.join(" ")
                ));
                if !words.iter().all(|word| body.contains(word)) {
                    return None;
                }
            }
            let title =
                r.title.as_deref().unwrap_or_else(|| r.text.lines().find(|line| !line.trim().is_empty()).unwrap_or(""));
            Some(Row::Note {
                id: r.id,
                title: one_line(title, 96),
                category: one_line(&r.category, 54),
                updated: r.updated,
                guess: r.origin == Origin::Inferred,
            })
        }));
        self.move_cur(0);
    }

    pub fn user_key(&mut self, c: char, row: usize) {
        if self.section != Section::User || self.focus != Focus::Main {
            return;
        }
        match c {
            '/' => self.ask(Ask::UserQuery, "Find in User only", &self.user.query.clone()),
            'i' => {
                let Some(Row::Note { id, .. }) = self.user.rows.get(row) else {
                    self.say("Select a User note first; Enter opens a category", false);
                    return;
                };
                let Ok(note) = Personal::read_note(&self.home, *id) else {
                    self.say("User note changed; press F5", true);
                    return;
                };
                let lines = inspector_rows(applicability(&note, &crate::settings::Settings::load(&self.home)));
                // Choose has no clipboard binding. Do not append to the ordinary
                // note Message: its copy command is a separate existing contract.
                self.choose(&format!("When agents may use p{}", note.id), lines, vec![("Close", Act::Nothing)]);
            }
            'e' => {
                if let Some(Row::Note { id, .. }) = self.user.rows.get(row)
                    && let Ok(note) = Personal::read_note(&self.home, *id)
                {
                    self.ask(Ask::UserEdit(note.id), &format!("p{}: text (Enter saves)", note.id), &note.text);
                }
            }
            'c' => {
                if let Some(Row::Note { id, guess: true, .. }) = self.user.rows.get(row) {
                    let id = *id;
                    let done = Personal::change(&self.home, |p| {
                        let r = p.get_mut(id)?;
                        r.origin = Origin::Stated;
                        r.updated = now().max(r.updated);
                        Ok(())
                    });
                    self.say(
                        if done.is_ok() { "Yours now, no longer a guess" } else { "Could not save it" },
                        done.is_err(),
                    );
                    self.refresh_user();
                }
            }
            'd' => {
                if let Some(Row::Note { id, title, .. }) = self.user.rows.get(row).cloned() {
                    self.choose(
                        "Forget this note?",
                        vec![format!("p{id} · {title}"), "Agents no longer get it.".into()],
                        vec![("Keep it", Act::Nothing), ("Forget it", Act::UserRemove(id))],
                    );
                }
            }
            'n' => self.ask(Ask::UserNewTitle, "New User note: title", ""),
            'r' => self.ask(Ask::UserDisplayName, "User display name", &self.user.name.clone()),
            'a' => {
                self.user.category = None;
                self.user.query.clear();
                self.refresh_user();
                self.set_cur(0);
            }
            '\n' | '→' => match self.user.rows.get(row).cloned() {
                Some(Row::Category(category, _)) => {
                    self.user.category = Some(category);
                    self.refresh_user();
                    self.set_cur(0);
                    self.say("On a note: Enter to read; i for when agents may use it", false);
                }
                Some(Row::Note { id, .. }) => {
                    let Ok(note) = Personal::read_note(&self.home, id) else {
                        self.say("User note changed; press F5", true);
                        return;
                    };
                    let title = format!("p{id} · {}", note.title.as_deref().unwrap_or("User note"));
                    let mut lines = vec![format!("{} · {}", note.category, note.origin.label()), String::new()];
                    lines.extend(note.text.lines().map(str::to_string));
                    lines.push(String::new());
                    lines.push(format!("Source: {}", note.source));
                    self.modal = Some(Modal::Message { title, lines });
                    self.message_scroll = 0;
                }
                None => {}
            },
            _ => {}
        }
    }

    pub fn user_remove(&mut self, id: u64) {
        let done = Personal::change(&self.home, |p| p.remove(id));
        self.say(if done.is_ok() { "Forgotten" } else { "Could not take it out" }, done.is_err());
        self.refresh_user();
    }

    pub fn user_answer(&mut self, ask: Ask, text: String) {
        if self.section != Section::User {
            return;
        }
        match ask {
            Ask::UserQuery => {
                self.user.query = one_line(&text, 120);
                self.refresh_user();
                self.set_cur(0);
            }
            Ask::UserDisplayName => {
                let changed = Personal::change(&self.home, |p| p.rename(&text));
                self.say(
                    if changed.is_ok() { "User display name saved" } else { "Use a short name with letters or spaces" },
                    changed.is_err(),
                );
                self.refresh_user();
            }
            Ask::UserEdit(id) => {
                let saved = Personal::change(&self.home, |p| {
                    let r = p.get_mut(id)?;
                    // rewritten by the owner: their own word
                    (r.text, r.origin) = (text, Origin::Stated);
                    r.updated = now().max(r.updated);
                    Ok(())
                });
                self.say(if saved.is_ok() { "Saved" } else { "Could not save the User note" }, saved.is_err());
                self.refresh_user();
            }
            Ask::UserNewTitle => self.ask(Ask::UserNewBody(text), "User note: text (Enter saves)", ""),
            Ask::UserNewBody(title) => {
                let category = self.user.category.as_deref().unwrap_or(DEFAULT_CATEGORY);
                let saved = Personal::change(&self.home, |p| {
                    let category =
                        p.resolve(Label::Category, category).or_else(|_| p.add_label(Label::Category, category))?;
                    let at = now();
                    p.add(Preference {
                        id: 0,
                        text,
                        title: Some(title),
                        category,
                        tags: Vec::new(),
                        origin: Origin::Stated,
                        source: "Entered in User".into(),
                        reason: None,
                        example: None,
                        created: at,
                        updated: at,
                    })
                });
                self.say(
                    if saved.is_ok() { "Saved locally in User" } else { "Could not save the User note" },
                    saved.is_err(),
                );
                self.user.query.clear();
                self.refresh_user();
            }
            _ => {}
        }
    }
}

/// As typed on any keyboard: İ and ı are i.
fn plain(text: &str) -> String {
    crate::index::one_i(&fold(text)).replace('\u{307}', "")
}

#[cfg(test)]
#[path = "user_applicability_tests.rs"]
mod applicability_tests;
