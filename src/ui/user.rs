//! Explicit private User view. No project state, sync, provider, usage log
//! or general search receives its material.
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
                    let settings = crate::settings::Settings::load(&self.home);
                    lines.push(format!("Agents get it: {}", recall::when(&note, &settings)));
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
