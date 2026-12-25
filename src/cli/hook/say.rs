//! What pg says unasked, and when: notes that bear on the user's message,
//! what is recorded about a file about to change, the fix of an error seen
//! before, the rules for a subagent. Each once in a conversation, short,
//! with the id to read the rest by; silence when nothing is close.

use crate::code::notes::CodeNotes;
use crate::index::Index;
use crate::note::Kind;
use crate::output::one_line;
use crate::project::env::Secret;
use crate::project::personal::recall;
use crate::project::{Home, Project, bridges, skills};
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

/// A skill is steps to follow: what it is for, and to open it first.
fn skill_line(project: &Project, id: &str, path: &str) -> String {
    let text = crate::project::files::read_text(&project.note_file(path)).unwrap_or_default();
    let name = path.trim_end_matches(".md").rsplit('/').next().unwrap_or(path).to_string();
    format!("- {id} (skill {name}): {} Open it before you start: pg read {id}", skills::about(&text, &name))
}

/// A note of the owner's own close to the message.
pub fn personal(home: &Home, told: &HashSet<String>, message: &str) -> Result<Option<Said>> {
    let Some((id, line, close)) = recall::for_message(home, told, message)? else { return Ok(None) };
    let why = format!("your own note, close to a message in meaning ({close:.2})");
    Ok(Said::new(
        "Paragma: about the user, close to this message (what they say now comes first; pg read --user <id>):".into(),
        vec![Given { id, line, why }],
    ))
}

/// The owner's notes to read before a command, and whether one of them
/// must be read first.
pub fn before(home: &Home, told: &HashSet<String>, command: &str) -> Result<Option<(Said, bool)>> {
    let found = recall::before(home, told, command)?;
    let must = found.iter().any(|(_, _, must)| *must);
    let notes = found
        .into_iter()
        .map(|(id, line, _)| Given { id, line, why: "your own rule for a command like this".into() })
        .collect();
    let head = if must {
        "Paragma: the user called this very important. Check it, then run the command again:"
    } else {
        "Paragma: the user's own rule for this command:"
    };
    Ok(Said::new(head.into(), notes).map(|s| (s, must)))
}

/// The provider chosen, and the project's key for it.
pub type Advisor = (&'static crate::advisor::Provider, Secret);

/// Notes the advisor is asked about.
const WEIGHED: usize = 10;
/// Nothing this near: nothing to ask about.
const FAR: f32 = 0.25;
/// What a note needs to be given: how sure the advisor is and how close the
/// note is, together.
const SURE: f32 = 1.00;

/// How sure the advisor is that the user stated something lasting.
const STATED: f32 = 0.6;

/// The notes near a message that the advisor keeps, the surest first, and
/// whether the user stated something to keep about them. None:
/// it did not answer.
fn weighed(
    home: &Home,
    index: &Index,
    (provider, key): &Advisor,
    message: &str,
) -> Option<(Vec<bearing::Bearing>, bool)> {
    let mut near = bearing::pool(index, message, WEIGHED).ok()?;
    near.retain(|b| b.close >= FAR);
    let texts: Vec<String> = near.iter().map(|b| format!("{}\n{}", b.heading, b.text)).collect();
    let model = crate::advisor::model(home, provider, key).ok()?;
    let advice = provider.weigh(key, &model, message, &texts).ok()?;
    let mut kept: Vec<(f32, bearing::Bearing)> =
        near.into_iter().zip(advice.notes).map(|(b, p)| (p + b.close, b)).filter(|(s, _)| *s >= SURE).collect();
    kept.sort_by(|a, b| b.0.total_cmp(&a.0));
    Some((kept.into_iter().map(|(_, b)| b).collect(), advice.lasting >= STATED))
}

/// Notes that bear on what the user just wrote: the project's own, and in
/// the room left those of the projects it hears over a bridge.
pub fn for_message(
    home: &Home,
    project: &Project,
    told: &HashSet<String>,
    room: Room,
    message: &str,
    advisor: Option<&Advisor>,
) -> Result<Option<Said>> {
    let mut given: Vec<Given> = Vec::new();
    let mut add = |found: Vec<bearing::Bearing>, from: &str, project: &Project| {
        for b in found {
            let id = format!("{from}{}", b.id);
            given.push(Given {
                line: match skills::is_skill(project, &b.path) {
                    true => skill_line(project, &id, &b.path),
                    false => line(&id, b.kind, &b.heading, &bearing::part_about(&b.text, message)),
                },
                why: format!("close to a message in meaning ({:.2})", b.close),
                id,
            });
        }
        given.len()
    };
    let index = Index::open(project)?;
    let weighed = advisor.and_then(|key| weighed(home, &index, key, message));
    let stated = weighed.as_ref().is_some_and(|w| w.1) && crate::settings::Settings::load(home).personal;
    let found = match weighed {
        Some((kept, _)) => kept.into_iter().filter(|b| !told.contains(&b.id)).take(room.message).collect(),
        // no advisor, or no answer from it in time
        None => bearing::on(&index, message, told, room.message)?,
    };
    let mut have = add(found, "", project);
    for other in bridges::heard(home, project) {
        if have >= room.message {
            break;
        }
        let from = format!("{}:", other.name);
        let told: HashSet<String> = told.iter().filter_map(|t| t.strip_prefix(&from)).map(str::to_string).collect();
        have = add(bearing::on(&Index::open(&other)?, message, &told, room.message - have)?, &from, &other);
    }
    let said = Said::new(
        format!(
            "Paragma: from the memory of project {}, close to this message (what the user says now comes first; \
             a whole note: pg read <id>):",
            project.name
        ),
        given,
    );
    if !stated {
        return Ok(said);
    }
    let mut said = said.unwrap_or_default();
    if !said.text.is_empty() {
        said.text.push('\n');
    }
    said.text.push_str(KEEP_IT);
    Ok(Some(said))
}

/// Said with the very message in which the user stated it.
const KEEP_IT: &str = "Paragma: this message seems to state something lasting about the user or how they want you to work. If it does and it is not kept yet, keep it before you go on: pg write --user \"<one sentence>\" --why \"...\" (for this project alone: pg write --rule \"...\"), and say so in one line.";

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

/// The recorded fix of the first of these error lines that has one, here or
/// in a project heard over a bridge.
pub fn for_errors(home: &Home, project: &Project, told: &HashSet<String>, lines: &[String]) -> Result<Option<Said>> {
    let mut places = vec![(project.clone(), String::new())];
    places.extend(bridges::heard(home, project).into_iter().map(|p| (p.clone(), format!("{}:", p.name))));
    for (place, from) in places {
        let index = Index::open(&place)?;
        for error in lines {
            let Some(known) = super::super::run::known(&index, &place, error)? else { continue };
            let Some(short) = super::super::run::known_id(&known) else { continue };
            let id = format!("{from}{short}");
            if told.contains(&id) {
                continue;
            }
            let known = known.replacen(short, &id, 1).replace(&format!("pg read {short}"), &format!("pg read {id}"));
            let head = "Paragma: this error is recorded (check that it is the same cause):".to_string();
            let why = format!("the recorded fix of \"{}\"", one_line(error, 80));
            return Ok(Said::new(head, vec![Given { id, line: format!("- {known}"), why }]));
        }
    }
    Ok(None)
}

/// Tests pass again after an error memory does not know: worth keeping now,
/// while the cause is known.
pub fn for_a_fix(project: &Project, tests: &[String], error: &str) -> Result<Option<Said>> {
    let index = Index::open(project)?;
    if super::super::run::known(&index, project, error)?.is_some() {
        return Ok(None);
    }
    let error = one_line(error, 160);
    let tests = one_line(&tests.join(", "), 120);
    Ok(Some(Said {
        text: format!(
            "Paragma: {tests} pass again; they failed with {error:?}, which memory does not know. If it can come back, keep it: \
             pg write --error {error:?} --cause \"...\" --fix \"...\""
        ),
        ..Said::default()
    }))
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
