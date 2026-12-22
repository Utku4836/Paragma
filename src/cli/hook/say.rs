//! What pg says unasked, and when: notes that bear on the user's message,
//! what is recorded about a file about to change, the fix of an error seen
//! before, the rules for a subagent. Each once in a conversation, short,
//! with the id to read the rest by; silence when nothing is close.

use crate::code::notes::CodeNotes;
use crate::index::Index;
use crate::note::Kind;
use crate::output::one_line;
use crate::project::Project;
use crate::search::bearing;
use anyhow::Result;
use std::collections::HashSet;

/// Characters of a note given; the rest is a `pg read` away.
const CHARS: usize = 280;
/// Characters of a rule in a subagent's list.
const RULE_CHARS: usize = 160;

/// Text for the agent and the notes in it.
#[derive(Default, Debug)]
pub struct Said {
    pub text: String,
    pub ids: Vec<String>,
    /// Why each was given, for `pg ls --given`.
    pub why: Vec<String>,
}

struct Given {
    id: String,
    line: String,
    why: String,
}

/// How much may be said, by the mode (settings.rs).
#[derive(Clone, Copy)]
pub struct Room {
    message: usize,
    files: usize,
    rules: usize,
    /// Tokens of the brief at a conversation's start.
    pub brief: usize,
}

impl Room {
    /// None: nothing unasked.
    pub fn of(mode: &str) -> Option<Room> {
        match mode {
            "manual" => None,
            "economical" => Some(Room { message: 1, files: 1, rules: 8, brief: 450 }),
            _ => Some(Room { message: 2, files: 3, rules: 20, brief: 1200 }),
        }
    }
}

impl Said {
    fn new(head: String, notes: Vec<Given>) -> Option<Said> {
        if notes.is_empty() {
            return None;
        }
        let lines: Vec<&str> = notes.iter().map(|n| n.line.as_str()).collect();
        let text = format!("{head}\n{}", lines.join("\n"));
        let (ids, why) = notes.into_iter().map(|n| (n.id, n.why)).unzip();
        Some(Said { text, ids, why })
    }

    /// The one line the user sees.
    pub fn shown(&self) -> String {
        format!("Paragma: {}", self.ids.join(", "))
    }
}

fn line(id: &str, kind: Kind, title: &str, text: &str) -> String {
    // a rule's title is only the group it is in
    let title = if kind == Kind::Rule { String::new() } else { one_line(title.trim(), 80) };
    let text = one_line(text.trim(), CHARS);
    let title = if title.is_empty() || text.starts_with(&title) { String::new() } else { format!("{title}: ") };
    format!("- {id} ({}): {title}{text}", kind.as_str())
}

/// Notes that bear on what the user just wrote.
pub fn for_message(project: &Project, told: &HashSet<String>, room: Room, message: &str) -> Result<Option<Said>> {
    let index = Index::open(project)?;
    let found = bearing::on(&index, message, told, room.message)?;
    Ok(Said::new(
        format!(
            "Paragma: from the memory of project {}, close to this message (what the user says now comes first; \
             a whole note: pg read <id>):",
            project.name
        ),
        found
            .into_iter()
            .map(|b| Given {
                line: line(&b.id, b.kind, &b.heading, &b.text),
                why: format!("close to a message in meaning ({:.2})", b.close),
                id: b.id,
            })
            .collect(),
    ))
}

/// Rules, decisions and errors that name these files (each as "folder/path")
/// or the symbols in the edit's text; what binds the edit first.
pub fn for_files(
    project: &Project,
    told: &HashSet<String>,
    room: Room,
    files: &[String],
    text: &str,
) -> Result<Option<Said>> {
    let index = Index::open(project)?;
    let notes = CodeNotes::load(&index)?;
    let (mut found, mut others): (Vec<Given>, Vec<Given>) = Default::default();
    for file in files {
        for l in notes.touched(file, text) {
            if told.contains(&l.id) || found.iter().chain(&others).any(|g| g.id == l.id) {
                continue;
            }
            let list = if l.kind == Kind::Rule { &mut found } else { &mut others };
            list.push(Given {
                id: l.id.clone(),
                line: line(&l.id, l.kind, "", &l.text),
                why: format!("recorded about {file}, which was being changed"),
            });
        }
    }
    found.extend(others);
    found.truncate(room.files);
    Ok(Said::new("Paragma: recorded about the file being changed (a whole note: pg read <id>):".into(), found))
}

/// The recorded fix of the first of these error lines that has one.
pub fn for_errors(project: &Project, told: &HashSet<String>, lines: &[String]) -> Result<Option<Said>> {
    let index = Index::open(project)?;
    for error in lines {
        let Some(known) = super::super::run::known(&index, project, error)? else { continue };
        let Some(id) = super::super::run::known_id(&known).map(str::to_string) else { continue };
        if !told.contains(&id) {
            let head = "Paragma: this error is recorded (check that it is the same cause):".to_string();
            let why = format!("the recorded fix of \"{}\"", one_line(error, 80));
            return Ok(Said::new(head, vec![Given { id, line: format!("- {known}"), why }]));
        }
    }
    Ok(None)
}

/// What a subagent must know: it sees neither the brief nor the message.
pub fn for_subagent(project: &Project, room: Room) -> Result<Option<Said>> {
    let index = Index::open(project)?;
    let rules = index.pieces_of(Kind::Rule)?;
    let more = rules.len().saturating_sub(room.rules);
    let mut notes: Vec<Given> = rules
        .into_iter()
        .take(room.rules)
        .map(|p| Given {
            line: format!("- {}: {}", p.id, one_line(p.text.trim(), RULE_CHARS)),
            id: p.id,
            why: String::new(),
        })
        .collect();
    if let (Some(last), true) = (notes.last_mut(), more > 0) {
        last.line.push_str(&format!("\n({more} more: pg read rules)"));
    }
    Ok(Said::new(
        format!(
            "Paragma: this folder belongs to project {}. Its rules hold for your work too; its notes: pg find \"<topic>\".",
            project.name
        ),
        notes,
    ))
}
