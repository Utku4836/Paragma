//! What the autonomous mode may do: a closed list of small actions, each
//! applied by pg's own code, written to the event log (`auto`, what
//! "model") and taken back by `pg undo`. Nothing outside this list, and
//! nothing deleted: notes go to the archive, steps are ticked or dropped,
//! records are marked.
//!
//! An action is JSON (`{"op": ...}`): kept as it is in a question pg asks,
//! applied when the answer is yes.

use crate::index::{Index, update_note};
use crate::note::{Note, rule_line};
use crate::output::{date, now, one_line};
use crate::project::{
    Project,
    files::{self, NoteStamp},
    plan,
};
use crate::record::{self, DecisionInput};
use crate::state::State;
use crate::state::journal::Did;
use anyhow::{Result, bail};
use serde_json::{Value, json};

/// The archive the mode keeps tidy: a plain folder of the project, there
/// from the start (like `<project>-skills/`), notes in the folders they
/// had. Search leaves it out (index/sync.rs).
pub fn archive_dir(project: &Project) -> String {
    format!("{}-archive", project.name)
}

/// Makes the empty archive folder (with a short README) when missing.
pub fn ensure_archive(project: &Project) {
    let dir = project.dir.join(archive_dir(project));
    if dir.is_dir() {
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
    let _ = crate::project::files::write_atomic(
        &dir.join("README.md"),
        b"Notes that are over: replaced, about code that is gone, or about finished work. Each starts with a line saying when, by whom and why it came here, and how to bring it back. Search leaves this folder out.\n",
    );
}

/// The line put at the top of an archived note.
pub const ARCHIVED: &str = "> Archived";

/// What an action is about, for people: "rule \"...\"", "step \"...\"".
pub fn describe(a: &Value) -> String {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    match s("op").as_str() {
        "record_rule" => format!("recorded the rule \"{}\"", one_line(&s("text"), 70)),
        "record_decision" if a["rejected"].as_bool() == Some(true) => {
            format!("recorded an option the user ruled out: \"{}\"", one_line(&s("text"), 70))
        }
        "record_decision" => format!("recorded the decision \"{}\"", one_line(&s("text"), 70)),
        "record_step" => format!("added the step \"{}\"", one_line(&s("text"), 70)),
        "file" => match s("kind").as_str() {
            "rule" => format!("recorded the rule \"{}\" (from inbox/)", one_line(&s("text"), 70)),
            "decision" => format!("recorded the decision \"{}\" (from inbox/)", one_line(&s("text"), 70)),
            _ => format!("added the step \"{}\" (from inbox/)", one_line(&s("text"), 70)),
        },
        "record_note" => format!("wrote {} \"{}\"", s("rel").trim_end_matches(".md"), one_line(&s("text"), 60)),
        "retire" => format!("marked {} as replaced by {}", s("old"), s("new")),
        "move" => format!("moved {} to {}", s("rel").trim_end_matches(".md"), s("to").trim_end_matches(".md")),
        "archive" => format!("archived {} ({})", s("rel").trim_end_matches(".md"), s("reason")),
        "close_step" => format!("ticked off the step \"{}\"", one_line(&s("text"), 70)),
        "reopen_step" => format!("opened the step \"{}\" again ({})", one_line(&s("text"), 70), s("reason")),
        "mark" => format!("marked {} {}: {}", s("rel").trim_end_matches(".md"), s("key"), s("value")),
        "over" => format!("marked {} as over ({})", s("id"), s("reason")),
        "split" => format!("split {} at its headings", s("rel").trim_end_matches(".md")),
        "relink" => format!("pointed [[{}]] in {} to [[{}]]", s("from"), s("rel").trim_end_matches(".md"), s("to")),
        other => other.to_string(),
    }
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// What makes an action the same action, whenever it is proposed: its
/// verdict is kept under it (gate.rs).
pub fn fingerprint(a: &Value) -> String {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    let folder = |p: &str| p.rsplit_once('/').map_or(String::new(), |(f, _)| f.to_string());
    match s("op").as_str() {
        op @ ("record_rule" | "record_decision" | "record_step" | "record_note") => {
            format!("{op}|{}", norm(&s("text")))
        }
        "file" => format!("file|{}|{}", s("kind"), norm(&s("text"))),
        "retire" => format!("retire|{}|{}", s("old"), s("new")),
        "move" => format!("move|{}|{}", s("rel"), folder(&s("to"))),
        "archive" => format!("archive|{}", s("rel")),
        "close_step" => format!("close_step|{}", norm(&s("text"))),
        "reopen_step" => format!("reopen_step|{}", norm(&s("text"))),
        "mark" => format!("mark|{}|{}", s("rel"), s("key")),
        "over" => format!("over|{}", s("id")),
        "split" => format!("split|{}", s("rel")),
        "relink" => format!("relink|{}|{}", s("rel"), s("from")),
        other => format!("{other}|{a}"),
    }
}

/// What an action changes: two actions on the same thing are not both
/// decided at once.
pub fn target(a: &Value) -> String {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    match s("op").as_str() {
        "close_step" | "record_step" | "reopen_step" => format!("step|{}", norm(&s("text"))),
        "retire" => format!("record|{}", s("old")),
        "over" => format!("record|{}", s("id")),
        "archive" | "move" | "mark" | "record_note" | "split" | "relink" => format!("note|{}", s("rel")),
        "file" => format!("note|{}", s("inbox")),
        _ => format!("text|{}", norm(&s("text"))),
    }
}

/// Whether an action can still be done now: the step still open, the note
/// still there, the record still in force. Why not, when not.
pub fn applicable(project: &Project, a: &Value) -> std::result::Result<(), String> {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    let exists = |rel: &str| project.dir.join(rel).is_file() || project.note_file(rel).is_file();
    let plan = || Note::parse(&crate::project::files::read_text(&project.note_file(plan::FILE)).unwrap_or_default());
    let in_force = |id: &str| -> bool {
        let Ok(index) = Index::open(project) else { return false };
        match index.note_by_ref(id) {
            Ok(Some(row)) if row.path == record::RULES_FILE => true,
            Ok(Some(row)) => index.props_at(&row.path)["status"].as_str() != Some("superseded"),
            _ => false,
        }
    };
    let op = s("op");
    let step_pending = |text: &str| plan::steps(&plan()).iter().any(|st| st.pending() && st.text == text.trim());
    match op.as_str() {
        "close_step" if !step_pending(&s("text")) => Err("the step is no longer open".into()),
        "reopen_step" if !plan::steps(&plan()).iter().any(|st| st.done && st.text == s("text").trim()) => {
            Err("the step is not ticked".into())
        }
        "record_step" if step_pending(&s("text")) => Err("the step is in the plan already".into()),
        "retire" if !in_force(&s("old")) => Err(format!("{} is no longer in force", s("old"))),
        "retire" if !in_force(&s("new")) => Err(format!("{} is not in force", s("new"))),
        "over" if !in_force(&s("id")) => Err(format!("{} is no longer in force", s("id"))),
        "archive" | "mark" | "move" | "split" | "relink" if !exists(&s("rel")) => Err(format!("{} is gone", s("rel"))),
        "move" if exists(&s("to")) => Err(format!("{} exists", s("to"))),
        "file" if !exists(&s("inbox")) => Err(format!("{} is no longer in inbox/", s("inbox"))),
        "file" if body_of(project, &s("inbox")).trim() != s("text").trim() => Err("the inbox text changed".into()),
        "record_note" if exists(&s("rel")) => Err(format!("{} exists", s("rel"))),
        _ => Ok(()),
    }
}

/// Applies an action; what it did, for the event log. Dry mode never
/// calls this.
pub fn apply(project: &Project, a: &Value) -> Result<Value> {
    let state = State::open(project)?;
    let mut undo = apply_inner(project, a)?;
    // the verdict to mark when it is taken back (what pg learns from)
    for k in ["question", "fp"] {
        if let Some(v) = a[k].as_str() {
            undo[k] = Value::String(v.to_string());
        }
    }
    if let Err(error) = state.record(Did::Auto { what: "model".into(), target: describe(a), detail: undo.to_string() })
    {
        return Err(rollback(project, &undo, error));
    }
    Ok(undo)
}

#[derive(Debug)]
pub(super) enum Recovery {
    RolledBack,
    Incomplete(String),
}

impl std::fmt::Display for Recovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RolledBack => write!(f, "pg rolled its change back"),
            Self::Incomplete(e) => write!(f, "automatic rollback incomplete ({e}); inspect the project"),
        }
    }
}

// A compensating action is not a user correction: it must not teach the
// model that the user rejected its judgement.
fn rollback(project: &Project, undo: &Value, error: anyhow::Error) -> anyhow::Error {
    match undo_inner(project, undo) {
        Ok(_) => error.context(Recovery::RolledBack),
        Err(undo_error) => error.context(Recovery::Incomplete(undo_error.to_string())),
    }
}

// Create under the write lock. Testing a free path before the lock and
// using the normal write operation would overwrite a concurrent edit.
fn create_note(project: &Project, rel: &str, text: &str, owned: bool) -> Result<NoteStamp> {
    let state = State::open(project)?;
    let (id, (), rendered) = crate::index::update_note_checked(project, rel, None, |note, _, _| {
        note.props.set_text("type", crate::note::Kind::Note.as_str());
        note.props.set_text("title", rel.trim_end_matches(".md").rsplit('/').next().unwrap_or(rel));
        if owned {
            note.props.set_text("by", "pg");
        }
        note.body = text.to_string();
        Ok(())
    })?;
    let stamp = NoteStamp::rendered(&id, rendered.as_bytes());
    if let Err(e) =
        state.record(Did::Write { kind: project.rel(&project.note_file(rel)), id: id.clone(), what: "created".into() })
    {
        return Err(rollback(project, &json!({"op":"record_note","rel":rel,"id":id,"created":stamp_value(&stamp)}), e));
    }
    Ok(stamp)
}

fn stamp_value(stamp: &NoteStamp) -> Value {
    json!({"id":stamp.id,"digest":stamp.digest})
}

fn stamp(value: &Value) -> Result<NoteStamp> {
    let id = value["id"].as_str().filter(|s| !s.is_empty());
    let digest = value["digest"].as_str().filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    match (id, digest) {
        (Some(id), Some(digest)) => Ok(NoteStamp { id: id.into(), digest: digest.into() }),
        _ => bail!("no exact note evidence for this action; inspect it and take it back manually"),
    }
}

fn apply_inner(project: &Project, a: &Value) -> Result<Value> {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    let undo = match s("op").as_str() {
        // a text that waited in inbox/, recorded as what it is: the inbox
        // note goes to .archive (the record holds its words)
        "file" => {
            let inbox = s("inbox");
            let (note, original) = NoteStamp::read(&project.dir.join(&inbox))?;
            if note.body.trim() != s("text").trim() {
                bail!("the inbox text changed");
            }
            let record = json!({"op": format!("record_{}", s("kind")), "text": s("text")});
            let inner = apply_inner(project, &record)?;
            let kept =
                crate::cli::rm::archive_note(project, &inbox, &original).map_err(|e| rollback(project, &inner, e))?;
            json!({"op":"file","inner":inner,"inbox":inbox,"kept":kept,"original":stamp_value(&original)})
        }
        "record_rule" => {
            let text = record::rule_from(&s("text"), Some("user"));
            let w = record::add_rule(project, &text)?;
            // write_rule normalizes whitespace, but not punctuation or case.
            let stored = text.split_whitespace().collect::<Vec<_>>().join(" ");
            json!({"op":"record_rule","id":w.id,"created":files::digest(stored.as_bytes())})
        }
        "record_decision" => {
            let text = s("text");
            let alternatives = a["alternatives"].as_str();
            let d = DecisionInput { text: &text, title: None, why: None, alternatives, supersedes: None, commit: None };
            let (w, rel, created) = record::add_decision(project, &d, a["rejected"] == true)?;
            json!({"op":"record_decision","id":w.id,"rel":rel,"created":stamp_value(&created)})
        }
        "record_step" => {
            let text = s("text");
            let (_, added) = update_note(project, plan::FILE, |n, _, _| Ok(plan::add_step(n, &text)))?;
            if !added {
                bail!("the step is in the plan already");
            }
            json!({"op": "record_step", "text": text})
        }
        "record_note" => {
            let rel = s("rel");
            let created = create_note(project, &rel, &s("text"), true)?;
            json!({"op":"record_note","rel":rel,"id":created.id,"created":stamp_value(&created)})
        }
        "retire" => {
            record::retire(project, &s("old"), &s("new"))?;
            json!({"op": "retire", "old": s("old")})
        }
        "move" => {
            let (from, to) = (s("rel"), s("to"));
            let (_, original) = NoteStamp::read(&project.dir.join(&from))?;
            let moved = crate::cli::mv::move_note_checked(project, &from, &to, &original)?;
            json!({"op":"move","from":to,"to":from,"moved":stamp_value(&moved)})
        }
        "archive" => {
            let rel = s("rel");
            let (_, original) = NoteStamp::read(&project.dir.join(&rel))?;
            archive(project, &rel, &s("reason"), &original)?
        }
        "reopen_step" => {
            let text = s("text");
            let (_, n) = update_note(project, plan::FILE, |n, _, _| {
                let i = plan::steps(n).iter().position(|st| st.done && st.text == text);
                Ok(i.and_then(|i| plan::reopen_number(n, i + 1)))
            })?;
            if n.is_none() {
                bail!("no such ticked step");
            }
            json!({"op": "reopen_step", "text": text})
        }
        "close_step" => {
            let text = s("text");
            let (_, closed) = update_note(project, plan::FILE, |n, _, _| Ok(plan::close_step(n, &text)))?;
            if !closed {
                bail!("no such open step");
            }
            json!({"op": "close_step", "text": text})
        }
        "mark" => {
            let (rel, key, value) = (s("rel"), s("key"), s("value"));
            let mut before = None;
            update_note(project, &rel, |n, _, _| {
                before = n.props.text(&key).map(str::to_string);
                n.props.set_text(&key, value.clone());
                Ok(())
            })?;
            json!({"op": "mark", "rel": rel, "key": key, "before": before,"written":value})
        }
        // a note with separate subjects under its headings: a note for each,
        // in its words; the whole to the archive
        "split" => {
            let rel = s("rel");
            let (note, original) = NoteStamp::read(&project.dir.join(&rel))?;
            let body = note.body;
            let (head, sections) = match body.split_once("\n## ") {
                Some((h, rest)) => (h.trim().to_string(), rest.split("\n## ").map(str::to_string).collect::<Vec<_>>()),
                None => bail!("{rel} has no headings to split at"),
            };
            if sections.len() < 2 {
                bail!("{rel} has one heading");
            }
            let folder = rel.rsplit_once('/').map_or(String::new(), |(f, _)| f.to_string());
            let mut parts = Vec::new();
            let mut created = json!({});
            let result = (|| -> Result<Value> {
                for (i, sec) in sections.iter().enumerate() {
                    let heading = sec.lines().next().unwrap_or("").trim().to_string();
                    let rest = sec.split_once('\n').map_or("", |(_, r)| r).trim();
                    let mut text = format!("## {heading}\n\n{rest}");
                    if i == 0 && !head.is_empty() {
                        text = format!("{head}\n\n{text}");
                    }
                    let part = super::jobs::free_in(project, &folder, &heading);
                    let stamp = create_note(project, &part, &text, false)?;
                    created[&part] = stamp_value(&stamp);
                    parts.push(part);
                }
                let into = parts.iter().map(|p| p.trim_end_matches(".md")).collect::<Vec<_>>().join(", ");
                archive(project, &rel, &format!("split into {into}"), &original)
            })();
            let archived =
                result.map_err(|e| rollback(project, &json!({"op":"split","parts":parts,"created":created}), e))?;
            json!({"op": "split", "parts": parts, "created":created,"archived": archived})
        }
        // a [[link]] to a note that was moved, pointed to its new place
        "relink" => {
            let (rel, from, to) = (s("rel"), s("from"), s("to"));
            let (_, (offsets, after)) = update_note(project, &rel, |n, _, _| {
                let (body, offsets) = relinked(&n.body, &from, &to);
                if offsets.is_empty() || from == to {
                    bail!("no [[{from}]] in {rel}");
                }
                n.body = body;
                Ok((offsets, super::gate::hash(n.body.trim_end())))
            })?;
            json!({"op":"relink","rel":rel,"from":from,"to":to,"offsets":offsets,"after":after})
        }
        // a plan or order decision whose steps are all done: in force no more
        "over" => {
            let id = s("id");
            let Some(row) = Index::open(project)?.note_by_ref(&id)? else { bail!("no record {id:?}") };
            update_note(project, &row.path, |n, _, _| {
                n.props.set_text("status", "superseded");
                n.props.set_text("over", s("reason"));
                n.props.set_text("until", date(now()));
                Ok(())
            })?;
            json!({"op": "over", "id": id})
        }
        other => bail!("not an action pg knows: {other:?}"),
    };
    Ok(undo)
}

fn archive(project: &Project, rel: &str, reason: &str, original: &NoteStamp) -> Result<Value> {
    ensure_archive(project);
    let mut to = format!("{}/{rel}", archive_dir(project));
    let mut n = 2;
    while project.dir.join(&to).exists() {
        to = format!("{}/{}-{n}.md", archive_dir(project), rel.trim_end_matches(".md"));
        n += 1;
    }
    let line = format!(
        "{ARCHIVED} {} by pg: {reason}. Back: pg mv {} {}",
        date(now()),
        to.trim_end_matches(".md"),
        rel.trim_end_matches(".md")
    );
    let moved = crate::cli::mv::move_note_checked(project, rel, &to, original)?;
    match in_archive(project, &to, &moved, |n| n.body = format!("{line}\n\n{}", n.body.trim_start())) {
        Ok(marked) => Ok(json!({"op":"archive","from":to,"to":rel,"moved":stamp_value(&marked)})),
        Err(e) => Err(rollback(project, &json!({"op":"move","from":to,"to":rel,"moved":stamp_value(&moved)}), e)),
    }
}

/// Takes an action back from what `apply` logged.
pub fn undo(project: &Project, detail: &str) -> Result<String> {
    let u: Value = serde_json::from_str(detail)?;
    let result = undo_inner(project, &u)?;
    // what the user takes back teaches pg to be surer next time (mod.rs)
    if let Some(q) = u["question"].as_str()
        && let Ok(state) = State::open(project)
    {
        let _ = super::store::log(
            &state,
            &super::store::Logged {
                job: "undo",
                question: q,
                model: "",
                sure: 0.0,
                answer: "",
                action: u["op"].as_str().unwrap_or(""),
                target: "",
                status: "undone",
            },
        );
        if let Some(fp) = u["fp"].as_str() {
            let _ = super::store::mark_verdict(&state, fp, "undone", None);
        }
    }
    Ok(result)
}

/// Undo edits apply only to a note still present under the mutation lock.
fn update_existing<T>(
    project: &Project,
    rel: &str,
    change: impl FnOnce(&mut Note) -> Result<T>,
) -> Result<(String, T)> {
    update_note(project, rel, |note, exists, _| {
        if !exists {
            bail!("{rel} is gone; there is no existing note to undo");
        }
        change(note)
    })
}

fn undo_inner(project: &Project, u: &Value) -> Result<String> {
    let s = |k: &str| u[k].as_str().unwrap_or("").to_string();
    Ok(match s("op").as_str() {
        "file" => {
            let inbox = s("inbox");
            let kept =
                u["kept"].as_str().ok_or_else(|| anyhow::anyhow!("archive path unknown; inspect before undo"))?;
            let original = stamp(&u["original"])?;
            let restored = crate::cli::mv::move_note_checked(project, kept, &inbox, &original)?;
            let said = undo_inner(project, &u["inner"]).map_err(|e| {
                rollback(project, &json!({"op":"move","from":inbox,"to":kept,"moved":stamp_value(&restored)}), e)
            })?;
            format!("{said}; {} is back in inbox/", inbox.trim_end_matches(".md"))
        }
        "record_rule" => {
            let id = s("id");
            let original = u["created"]
                .as_str()
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(|| anyhow::anyhow!("no exact rule evidence; inspect {id} and take it back manually"))?;
            let (_, found) = update_existing(project, record::RULES_FILE, |n| {
                if n.body
                    .lines()
                    .filter_map(rule_line)
                    .any(|(rid, text)| rid == id && files::digest(text.as_bytes()) != original)
                {
                    bail!("{id} was edited after creation");
                }
                let before = n.body.lines().count();
                n.body =
                    n.body.lines().filter(|l| rule_line(l).is_none_or(|(r, _)| r != id)).collect::<Vec<_>>().join("\n");
                Ok(n.body.lines().count() < before)
            })?;
            if found { format!("the rule {id} is out") } else { format!("{id} was already gone") }
        }
        "record_decision" | "record_note" => {
            let id = s("id");
            let created = stamp(&u["created"])?;
            anyhow::ensure!(id == created.id, "note id in journal does not match its evidence");
            // Follow a deliberate move by id, but not a replacement.
            // Revalidate the path under the archive lock.
            let rel = match Index::open(project)?.note_by_ref(&id)? {
                Some(row) => row.path,
                None => s("rel"),
            };
            if rel.is_empty() {
                bail!("no note path to undo for {id}");
            }
            crate::cli::rm::archive_note(project, &rel, &created)?;
            format!("{id} moved to .archive")
        }
        "record_step" => {
            let text = s("text");
            let (_, n) = update_existing(project, plan::FILE, |n| {
                let i = plan::steps(n).iter().position(|st| st.pending() && st.text == text);
                Ok(i.and_then(|i| plan::drop_number(n, i + 1)))
            })?;
            if n.is_some() {
                format!("the step \"{}\" is out", one_line(&text, 60))
            } else {
                "that step was already gone".into()
            }
        }
        "retire" => record::unretire(project, &s("old"))?,
        "move" => {
            let (from, to) = (s("from"), s("to"));
            crate::cli::mv::move_note_checked(project, &from, &to, &stamp(&u["moved"])?)?;
            format!("{} is back at {}", from.trim_end_matches(".md"), to.trim_end_matches(".md"))
        }
        "archive" => {
            let (from, to) = (s("from"), s("to"));
            if project.dir.join(&to).exists() {
                bail!("{to} already exists");
            }
            let marked = stamp(&u["moved"])?;
            let unmarked = in_archive(project, &from, &marked, |n| {
                if n.body.trim_start().starts_with(ARCHIVED) {
                    let rest = n.body.trim_start().split_once('\n').map(|x| x.1).unwrap_or("");
                    n.body = rest.trim_start().to_string();
                }
            })?;
            crate::cli::mv::move_note_checked(project, &from, &to, &unmarked)?;
            format!("{} is back", to.trim_end_matches(".md"))
        }
        "split" => {
            let parts: Vec<_> = u["parts"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).collect();
            let expected = parts.into_iter().map(|p| Ok((p, stamp(&u["created"][p])?))).collect::<Result<Vec<_>>>()?;
            // Preflight before restoring the source; archive_note repeats
            // each identity check under its lock immediately before rename.
            for (part, stamp) in &expected {
                stamp.verify(&project.dir.join(part))?;
            }
            let back = if u["archived"].is_object() { undo_inner(project, &u["archived"])? } else { String::new() };
            for (part, stamp) in expected {
                crate::cli::rm::archive_note(project, part, &stamp)?;
            }
            format!("the parts are in .archive/; {back}")
        }
        "relink" => {
            let (rel, from, to) = (s("rel"), s("from"), s("to"));
            let offsets = u["offsets"].as_array().filter(|values| !values.is_empty()).ok_or_else(|| {
                anyhow::anyhow!("no exact links recorded; inspect {rel} and take the change back manually")
            })?;
            update_existing(project, &rel, |n| {
                if u["after"] != super::gate::hash(n.body.trim_end()) {
                    bail!("{rel} was edited after relinking");
                }
                for offset in offsets.iter().rev() {
                    let start = offset.as_u64().and_then(|v| usize::try_from(v).ok()).unwrap_or(usize::MAX);
                    let span = start..start.saturating_add(to.len());
                    if n.body.get(span.clone()) != Some(to.as_str()) {
                        bail!("cannot identify the changed link");
                    }
                    n.body.replace_range(span, &from);
                }
                Ok(())
            })?;
            format!("[[{from}]] is back in {}", rel.trim_end_matches(".md"))
        }
        "over" => {
            let id = s("id");
            let Some(row) = Index::open(project)?.note_by_ref(&id)? else {
                return Ok(format!("{id} was already gone"));
            };
            update_existing(project, &row.path, |n| {
                if n.id() != Some(id.as_str()) {
                    bail!("{id} is no longer at {}", row.path);
                }
                n.props.set_text("status", "active");
                n.props.remove("over");
                n.props.remove("until");
                Ok(())
            })?;
            format!("{id} is in force again")
        }
        "reopen_step" => {
            let text = s("text");
            let (_, closed) = update_existing(project, plan::FILE, |n| Ok(plan::close_step(n, &text)))?;
            if closed {
                format!("the step \"{}\" is ticked again", one_line(&text, 60))
            } else {
                "that step was not open".into()
            }
        }
        "close_step" => {
            let text = s("text");
            let (_, n) = update_existing(project, plan::FILE, |n| {
                let i = plan::steps(n).iter().position(|st| st.done && st.text == text);
                Ok(i.and_then(|i| plan::reopen_number(n, i + 1)))
            })?;
            if n.is_some() {
                format!("the step \"{}\" is open again", one_line(&text, 60))
            } else {
                "that step was not ticked".into()
            }
        }
        "mark" => {
            let (rel, key) = (s("rel"), s("key"));
            update_existing(project, &rel, |n| {
                if u["written"].as_str().is_some_and(|v| n.props.text(&key) != Some(v)) {
                    bail!("the property changed after pg set it");
                }
                match u["before"].as_str() {
                    Some(b) => n.props.set_text(&key, b.to_string()),
                    None => n.props.remove(&key),
                }
                Ok(())
            })?;
            format!("{} is as it was", rel.trim_end_matches(".md"))
        }
        other => bail!("this pg does not know how to take back {other:?}"),
    })
}

/// A text with its [[links]] to `from` pointed to `to` (with a | label, a
/// # section or a ^ block kept).
fn relinked(text: &str, from: &str, to: &str) -> (String, Vec<usize>) {
    let needle = format!("[[{from}");
    let mut offsets = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut end = 0;
    for (at, _) in text.match_indices(&needle) {
        let after = at + needle.len();
        if !["]]", "|", "#", "^"].iter().any(|s| text[after..].starts_with(s)) {
            continue;
        }
        out.push_str(&text[end..at + 2]);
        offsets.push(out.len());
        out.push_str(to);
        end = after;
    }
    out.push_str(&text[end..]);
    (out, offsets)
}

/// Changes a note in the archive (not indexed: search leaves it out).
fn in_archive(project: &Project, rel: &str, expected: &NoteStamp, change: impl FnOnce(&mut Note)) -> Result<NoteStamp> {
    let _lock = files::WriteLock::take(&project.meta_dir())?;
    let file = project.dir.join(rel);
    let mut n = expected.verify(&file)?;
    change(&mut n);
    let rendered = n.render();
    files::write_atomic(&file, rendered.as_bytes())?;
    Ok(NoteStamp::rendered(&expected.id, rendered.as_bytes()))
}

/// A note's text without its header, for the model.
pub fn body_of(project: &Project, rel: &str) -> String {
    crate::project::files::read_text(&project.note_file(rel)).map(|t| Note::parse(&t).body).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Home;

    fn demo() -> (tempfile::TempDir, Project) {
        let tmp = tempfile::tempdir().unwrap();
        let project = Home { root: tmp.path().to_path_buf() }.create_project("demo").unwrap();
        (tmp, project)
    }

    fn inbox(project: &Project) -> Value {
        let text = "Review daily sales";
        let rel = super::super::jobs::keep_in_inbox(project, text).unwrap();
        json!({"op":"file","kind":"step","text":text,"inbox":rel})
    }

    fn has_step(project: &Project) -> bool {
        let text = std::fs::read_to_string(project.note_file(plan::FILE)).unwrap();
        plan::steps(&Note::parse(&text)).iter().any(|step| step.pending())
    }

    #[test]
    fn failed_journal_restores_exact_inbox_without_replacing_an_older_archive() {
        let (_tmp, project) = demo();
        let a = inbox(&project);
        let rel = a["inbox"].as_str().unwrap();
        let earlier = project.dir.join(".archive").join(rel);
        std::fs::create_dir_all(earlier.parent().unwrap()).unwrap();
        std::fs::write(&earlier, "older text").unwrap();
        let original = std::fs::read(project.note_file(rel)).unwrap();
        let state = State::open(&project).unwrap();
        state
            .conn()
            .execute_batch(
                "CREATE TRIGGER fail_auto BEFORE INSERT ON events WHEN NEW.action = 'auto'
            BEGIN SELECT RAISE(FAIL, 'journal unavailable'); END;",
            )
            .unwrap();
        let error = apply(&project, &a).unwrap_err();
        assert!(error.to_string().contains("rolled its change back"), "{error:#}");
        assert_eq!(std::fs::read(project.note_file(rel)).unwrap(), original);
        assert_eq!(std::fs::read_to_string(earlier).unwrap(), "older text");
        assert!(!has_step(&project));
    }

    #[test]
    fn failed_inbox_move_retracts_only_the_new_step() {
        let (_tmp, project) = demo();
        let a = inbox(&project);
        std::fs::write(project.dir.join(".archive"), "occupied").unwrap();
        let error = apply(&project, &a).unwrap_err();
        assert!(error.to_string().contains("rolled its change back"), "{error:#}");
        assert!(!has_step(&project));
        assert!(project.note_file(a["inbox"].as_str().unwrap()).is_file());
    }

    #[test]
    fn undo_does_not_remove_an_edited_note_or_learn_a_false_rejection() {
        let (_tmp, project) = demo();
        let action = json!({"op":"record_note","text":"first version","rel":"facts.md","question":"kind","fp":"test"});
        let u = apply(&project, &action).unwrap();
        let state = State::open(&project).unwrap();
        let v = crate::decide::store::Verdict { fp: "test".into(), status: "applied".into(), ..Default::default() };
        crate::decide::store::set_verdict(&state, &v).unwrap();
        crate::cli::write::write_note(&project, "facts.md", "important later edit", true).unwrap();
        assert!(undo(&project, &u.to_string()).is_err());
        assert!(body_of(&project, "facts.md").contains("important later edit"));
        assert_eq!(crate::decide::store::verdict(&state, "test").unwrap().status, "applied");
    }

    #[test]
    fn autonomous_duplicate_does_not_update_the_users_decision() {
        let (_tmp, project) = demo();
        let action = json!({"op":"record_decision","text":"Store inventory snapshots in SQLite.","alternatives":"CSV"});
        let id = apply(&project, &action).unwrap()["id"].as_str().unwrap().to_string();
        let file = project.dir.join(Index::open(&project).unwrap().note_by_ref(&id).unwrap().unwrap().path);
        let before = std::fs::read(&file).unwrap();
        let mut duplicate = action;
        duplicate["alternatives"] = json!("new suggestion");
        assert!(apply(&project, &duplicate).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
    #[test]
    fn rollback_does_not_rewrite_other_links_to_the_same_target() {
        let (_tmp, project) = demo();
        let before = "See [[today]], [[dün|yesterday]], [[dün#tags]] and [[today|now]].";
        crate::cli::write::write_note(&project, "facts.md", before, false).unwrap();
        let u = apply(&project, &json!({"op":"relink","from":"dün","to":"today","rel":"facts.md"})).unwrap();
        assert!(!body_of(&project, "facts.md").contains("dün"));
        undo(&project, &u.to_string()).unwrap();
        assert_eq!(body_of(&project, "facts.md").trim(), before);
    }
    #[test]
    fn stale_or_missing_note_evidence_cannot_archive_a_note() {
        let (_tmp, project) = demo();
        let rel = "weekly.md";
        let action = json!({"op":"record_note","text":"Plan the review","rel":rel});
        let journal = apply(&project, &action).unwrap();
        let path = project.note_file(rel);
        let (mut note, stamp) = NoteStamp::read(&path).unwrap();
        assert_eq!(journal["created"], stamp_value(&stamp));

        let mut legacy = journal;
        legacy["created"] = Value::Null;
        assert!(undo(&project, &legacy.to_string()).is_err());
        assert!(path.exists());

        let held = files::WriteLock::take(&project.meta_dir()).unwrap();
        let start = std::sync::Barrier::new(2);
        note.body.push_str("A new weekly item.\n");
        std::thread::scope(|s| {
            let attempt = s.spawn(|| {
                start.wait();
                crate::cli::rm::archive_note(&project, rel, &stamp)
            });
            start.wait();
            files::write_atomic(&path, note.render().as_bytes()).unwrap();
            drop(held);
            assert!(attempt.join().unwrap().is_err());
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), note.render());
        assert!(!project.dir.join(".archive").join(rel).exists());
    }

    #[test]
    fn guard_checks_exact_bytes_and_note_id() {
        let (_tmp, project) = demo();
        let rel = "weekly.md";
        let stamp = create_note(&project, rel, "Plan the review", true).unwrap();
        let file = project.note_file(rel);
        let original = std::fs::read(&file).unwrap();
        let wrong_id = NoteStamp { id: "n99".into(), ..stamp.clone() };
        assert!(crate::cli::rm::archive_note(&project, rel, &wrong_id).is_err());
        // Valid post-edit Markdown, same ID/content after parsing, different bytes.
        std::fs::write(&file, [b"\xef\xbb\xbf".as_slice(), &original].concat()).unwrap();
        assert!(crate::cli::rm::archive_note(&project, rel, &stamp).is_err());
        assert!(file.exists());
        std::fs::write(&file, original).unwrap();
        let saved = crate::cli::rm::archive_note(&project, rel, &stamp).unwrap();
        assert!(project.dir.join(saved).exists());
        assert!(!file.exists());
    }

    #[test]
    fn parallel_autonomous_recorders_add_one_rule() {
        let (_tmp, project) = demo();
        let start = std::sync::Barrier::new(2);
        let p = &project;
        let add = || {
            start.wait();
            record::add_rule(p, "Date invoices in UTC.")
        };
        std::thread::scope(|s| {
            let first = s.spawn(add);
            let second = add();
            assert_ne!(first.join().unwrap().is_ok(), second.is_ok());
        });
        assert_eq!(body_of(&project, record::RULES_FILE).matches("Date invoices in UTC.").count(), 1);
    }

    #[test]
    fn split_refuses_undo_if_a_part_has_changed() {
        let (_tmp, project) = demo();
        crate::cli::write::write_note(
            &project,
            "handbook.md",
            "# Handbook\n\n## Refunds\n\nUse receipts.\n\n## Orders\n\nUse order ids.",
            false,
        )
        .unwrap();
        let journal = apply(&project, &json!({"op":"split","rel":"handbook.md"})).unwrap();
        let archived = journal["archived"]["from"].as_str().unwrap();
        let part = journal["parts"][0].as_str().unwrap();
        crate::cli::write::write_note(&project, part, "User's extra tip.", true).unwrap();
        assert!(undo(&project, &journal.to_string()).is_err());
        assert!(body_of(&project, part).contains("User's extra tip."));
        assert!(project.dir.join(archived).is_file());
        assert!(!project.note_file("handbook.md").exists());
    }
    #[test]
    fn undo_keeps_an_edited_rule_with_the_same_words() {
        let (_tmp, project) = demo();
        let action = json!({"op":"record_rule","text":"Use UTC for invoices."});
        let journal = apply(&project, &action).unwrap();
        update_note(&project, record::RULES_FILE, |note, _, _| {
            note.body = note.body.replace("Use UTC", "Use utc");
            Ok(())
        })
        .unwrap();
        assert!(undo(&project, &journal.to_string()).is_err());
        assert!(body_of(&project, record::RULES_FILE).contains("Use utc"));
    }

    #[test]
    fn unedited_note_and_decision_can_still_be_undone() {
        let (_tmp, project) = demo();
        for action in [
            json!({"op":"record_note","rel":"weekly.md","text":"Plan the review"}),
            json!({"op":"record_decision","text":"Store inventory snapshots in SQLite."}),
        ] {
            let journal = apply(&project, &action).unwrap();
            let rel = journal["rel"].as_str().unwrap();
            let path = project.note_file(rel);
            let before = std::fs::read(&path).unwrap();
            undo(&project, &journal.to_string()).unwrap();
            assert!(!path.exists());
            assert_eq!(std::fs::read(project.dir.join(".archive").join(rel)).unwrap(), before);
        }
    }
    #[test]
    fn legacy_rule_and_relink_without_exact_evidence_require_manual_undo() {
        let (_tmp, project) = demo();
        let rule = record::add_rule(&project, "Date invoices in UTC.").unwrap();
        let text = "Leave [[today]] and [[today#notes]] unchanged.";
        crate::cli::write::write_note(&project, "links.md", text, false).unwrap();
        let legacy = [
            json!({"op":"record_rule","id":rule.id}),
            json!({"op":"relink","rel":"links.md","from":"yesterday","to":"today"}),
        ];
        for action in legacy {
            assert!(undo(&project, &action.to_string()).unwrap_err().to_string().contains("manually"));
        }
        assert!(body_of(&project, record::RULES_FILE).contains("Date invoices in UTC."));
        assert_eq!(body_of(&project, "links.md").trim(), text);
    }

    #[test]
    fn undo_does_not_recreate_missing_notes() {
        let (_tmp, project) = demo();
        let undo_cases = [
            (plan::FILE, json!({"op":"record_step","text":"task"})),
            (plan::FILE, json!({"op":"close_step","text":"task"})),
            (plan::FILE, json!({"op":"reopen_step","text":"task"})),
            ("labels.md", json!({"op":"mark","rel":"labels.md","key":"from","written":"pg"})),
            ("links.md", json!({"op":"relink","rel":"links.md","from":"then","to":"now","offsets":[2],"after":""})),
            (
                record::RULES_FILE,
                json!({"op":"record_rule","id":"r1","created":files::digest(b"Date invoices in UTC.")}),
            ),
            (record::RULES_REPLACED_FILE, json!({"op":"retire","old":"r1"})),
        ];
        for (rel, action) in undo_cases {
            assert!(undo(&project, &action.to_string()).is_err(), "{action}");
            assert!(!project.note_file(rel).exists(), "{rel}");
        }
    }
}
