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
use crate::project::{Project, plan};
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
        "record_note" if exists(&s("rel")) => Err(format!("{} exists", s("rel"))),
        _ => Ok(()),
    }
}

/// Applies an action; what it did, for the event log. Dry mode never
/// calls this.
pub fn apply(project: &Project, a: &Value) -> Result<Value> {
    let mut undo = apply_inner(project, a)?;
    // the verdict to mark when it is taken back (what pg learns from)
    for k in ["question", "fp"] {
        if let Some(v) = a[k].as_str() {
            undo[k] = Value::String(v.to_string());
        }
    }
    State::open(project)?.record(Did::Auto { what: "model".into(), target: describe(a), detail: undo.to_string() })?;
    Ok(undo)
}

fn apply_inner(project: &Project, a: &Value) -> Result<Value> {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    let undo = match s("op").as_str() {
        // a text that waited in inbox/, recorded as what it is: the inbox
        // note goes to .archive (the record holds its words)
        "file" => {
            let record = json!({"op": format!("record_{}", s("kind")), "text": s("text")});
            let inner = apply_inner(project, &record)?;
            let inbox = s("inbox");
            if project.dir.join(&inbox).exists() {
                crate::cli::rm::take_out(project, &inbox, false)?;
            }
            json!({"op": "file", "inner": inner, "inbox": inbox})
        }
        "record_rule" => {
            let text = record::rule_from(&s("text"), Some("user"));
            let w = record::rule(project, &text, None)?;
            if w.what != "created" {
                bail!("already a rule: {}", w.id);
            }
            json!({"op": "record_rule", "id": w.id})
        }
        "record_decision" => {
            let text = s("text");
            let alternatives = a["alternatives"].as_str();
            let d = DecisionInput { text: &text, title: None, why: None, alternatives, supersedes: None, commit: None };
            let w = record::decision(project, &d)?;
            if w.what != "created" {
                bail!("already a decision: {}", w.id);
            }
            if let Some(row) = Index::open(project)?.note_by_ref(&w.id)? {
                update_note(project, &row.path, |n, _, _| {
                    n.props.set_text("from", "the user");
                    n.props.set_text("by", "pg");
                    if a["rejected"].as_bool() == Some(true) {
                        n.props.set_text("rejected", "true");
                    }
                    Ok(())
                })?;
            }
            json!({"op": "record_decision", "id": w.id})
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
            if project.note_file(&rel).exists() {
                bail!("{rel} exists");
            }
            let (id, _) = crate::cli::write::write_note(project, &rel, &s("text"), false)?;
            update_note(project, &rel, |n, _, _| {
                n.props.set_text("by", "pg");
                Ok(())
            })?;
            json!({"op": "record_note", "rel": rel, "id": id})
        }
        "retire" => {
            record::retire(project, &s("old"), &s("new"))?;
            json!({"op": "retire", "old": s("old")})
        }
        "move" => {
            crate::cli::mv::move_note(project, &s("rel"), &s("to"))?;
            json!({"op": "move", "from": s("to"), "to": s("rel")})
        }
        "archive" => {
            let rel = s("rel");
            ensure_archive(project);
            let mut to = format!("{}/{rel}", archive_dir(project));
            let mut n = 2;
            while project.dir.join(&to).exists() {
                to = format!("{}/{}-{n}.md", archive_dir(project), rel.trim_end_matches(".md"));
                n += 1;
            }
            let line = format!(
                "{ARCHIVED} {} by pg: {}. Back: pg mv {} {}",
                date(now()),
                s("reason"),
                to.trim_end_matches(".md"),
                rel.trim_end_matches(".md")
            );
            // moved first, then the line: stopped in between, the note is in
            // the archive without its line, never in place with it
            crate::cli::mv::move_note(project, &rel, &to)?;
            in_archive(project, &to, |n| n.body = format!("{line}\n\n{}", n.body.trim_start()))?;
            json!({"op": "archive", "from": to, "to": rel})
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
            json!({"op": "mark", "rel": rel, "key": key, "before": before})
        }
        // a note with separate subjects under its headings: a note for each,
        // in its words; the whole to the archive
        "split" => {
            let rel = s("rel");
            let body = body_of(project, &rel);
            let (head, sections) = match body.split_once("\n## ") {
                Some((h, rest)) => (h.trim().to_string(), rest.split("\n## ").map(str::to_string).collect::<Vec<_>>()),
                None => bail!("{rel} has no headings to split at"),
            };
            if sections.len() < 2 {
                bail!("{rel} has one heading");
            }
            let folder = rel.rsplit_once('/').map_or(String::new(), |(f, _)| f.to_string());
            let mut parts = Vec::new();
            for (i, sec) in sections.iter().enumerate() {
                let heading = sec.lines().next().unwrap_or("").trim().to_string();
                let rest = sec.split_once('\n').map_or("", |(_, r)| r).trim();
                let mut text = format!("## {heading}\n\n{rest}");
                if i == 0 && !head.is_empty() {
                    text = format!("{head}\n\n{text}");
                }
                let part = super::jobs::free_in(project, &folder, &heading);
                crate::cli::write::write_note(project, &part, &text, false)?;
                parts.push(part);
            }
            let into = parts.iter().map(|p| p.trim_end_matches(".md")).collect::<Vec<_>>().join(", ");
            let archived =
                apply_inner(project, &json!({"op": "archive", "rel": rel, "reason": format!("split into {into}")}))?;
            json!({"op": "split", "parts": parts, "archived": archived})
        }
        // a [[link]] to a note that was moved, pointed to its new place
        "relink" => {
            let (rel, from, to) = (s("rel"), s("from"), s("to"));
            let (_, changed) = update_note(project, &rel, |n, _, _| {
                let before = n.body.clone();
                n.body = relinked(&n.body, &from, &to);
                Ok(n.body != before)
            })?;
            if !changed {
                bail!("no [[{from}]] in {rel}");
            }
            json!({"op": "relink", "rel": rel, "from": from, "to": to})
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

/// Takes an action back from what `apply` logged.
pub fn undo(project: &Project, detail: &str) -> Result<String> {
    let u: Value = serde_json::from_str(detail)?;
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
    undo_inner(project, &u)
}

fn undo_inner(project: &Project, u: &Value) -> Result<String> {
    let s = |k: &str| u[k].as_str().unwrap_or("").to_string();
    Ok(match s("op").as_str() {
        "file" => {
            let said = undo_inner(project, &u["inner"])?;
            let inbox = s("inbox");
            let kept = format!("{}/{inbox}", crate::cli::rm::ARCHIVE);
            if project.dir.join(&kept).exists() && !project.dir.join(&inbox).exists() {
                crate::cli::mv::move_note(project, &kept, &inbox)?;
            }
            format!("{said}; {} is back in inbox/", inbox.trim_end_matches(".md"))
        }
        "record_rule" => {
            let id = s("id");
            let (_, found) = update_note(project, record::RULES_FILE, |n, _, _| {
                let before = n.body.lines().count();
                n.body =
                    n.body.lines().filter(|l| rule_line(l).is_none_or(|(r, _)| r != id)).collect::<Vec<_>>().join("\n");
                Ok(n.body.lines().count() < before)
            })?;
            if found { format!("the rule {id} is out") } else { format!("{id} was already gone") }
        }
        "record_decision" | "record_note" => {
            let id = s("id");
            match Index::open(project)?.note_by_ref(&id)? {
                Some(row) => {
                    crate::cli::rm::take_out(project, &row.path, false)?;
                    format!("{id} moved to .archive")
                }
                None => format!("{id} was already gone"),
            }
        }
        "record_step" => {
            let text = s("text");
            let (_, n) = update_note(project, plan::FILE, |n, _, _| {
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
            crate::cli::mv::move_note(project, &s("from"), &s("to"))?;
            format!("{} is back at {}", s("from").trim_end_matches(".md"), s("to").trim_end_matches(".md"))
        }
        "archive" => {
            let (from, to) = (s("from"), s("to"));
            // the line out first, then back: stopped in between, the note
            // waits in the archive without its line
            in_archive(project, &from, |n| {
                if n.body.trim_start().starts_with(ARCHIVED) {
                    let rest = n.body.trim_start().split_once('\n').map(|x| x.1).unwrap_or("");
                    n.body = rest.trim_start().to_string();
                }
            })?;
            crate::cli::mv::move_note(project, &from, &to)?;
            format!("{} is back", to.trim_end_matches(".md"))
        }
        "split" => {
            for part in u["parts"].as_array().into_iter().flatten().filter_map(|p| p.as_str()) {
                if project.dir.join(part).exists() {
                    crate::cli::rm::take_out(project, part, false)?;
                }
            }
            let back = undo_inner(project, &u["archived"])?;
            format!("the parts are in .archive/; {back}")
        }
        "relink" => {
            let (rel, from, to) = (s("rel"), s("from"), s("to"));
            update_note(project, &rel, |n, _, _| {
                n.body = relinked(&n.body, &to, &from);
                Ok(())
            })?;
            format!("[[{from}]] is back in {}", rel.trim_end_matches(".md"))
        }
        "over" => {
            let id = s("id");
            let Some(row) = Index::open(project)?.note_by_ref(&id)? else {
                return Ok(format!("{id} was already gone"));
            };
            update_note(project, &row.path, |n, _, _| {
                n.props.set_text("status", "active");
                n.props.remove("over");
                n.props.remove("until");
                Ok(())
            })?;
            format!("{id} is in force again")
        }
        "reopen_step" => {
            let text = s("text");
            let (_, closed) = update_note(project, plan::FILE, |n, _, _| Ok(plan::close_step(n, &text)))?;
            if closed {
                format!("the step \"{}\" is ticked again", one_line(&text, 60))
            } else {
                "that step was not open".into()
            }
        }
        "close_step" => {
            let text = s("text");
            let (_, n) = update_note(project, plan::FILE, |n, _, _| {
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
            update_note(project, &rel, |n, _, _| {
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
fn relinked(text: &str, from: &str, to: &str) -> String {
    let mut out = text.to_string();
    for end in ["]]", "|", "#", "^"] {
        out = out.replace(&format!("[[{from}{end}"), &format!("[[{to}{end}"));
    }
    out
}

/// Changes a note in the archive (not indexed: search leaves it out).
fn in_archive(project: &Project, rel: &str, change: impl FnOnce(&mut Note)) -> Result<()> {
    let _lock = crate::project::files::WriteLock::take(&project.meta_dir())?;
    let file = project.dir.join(rel);
    let mut n = Note::parse(&crate::project::files::read_text(&file)?);
    change(&mut n);
    crate::project::files::write_atomic(&file, n.render().as_bytes())
}

/// A note's text without its header, for the model.
pub fn body_of(project: &Project, rel: &str) -> String {
    crate::project::files::read_text(&project.note_file(rel)).map(|t| Note::parse(&t).body).unwrap_or_default()
}
