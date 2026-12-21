//! The questions that wait on the user, kept in the project note so that no
//! conversation asks one twice or forgets it. The brief and `pg steps` list
//! the open ones.
//!
//! ```text
//! pg write --ask "Which address goes on the invoices?"   a question for the user
//! pg write --answer 2 "The registered office"            question 2 answered
//! pg write --answers '[{"question": "2", "answer": "..."}]'   many answered at once
//! ```

use super::{Context, NOT_FOUND, USAGE, fail};
use crate::index::update_note;
use crate::note::{Kind, Note};
use crate::project::{Project, files, plan};
use anyhow::Result;

/// The answers a `--json` gives: (question, answer) pairs, in order.
pub fn answers_of(text: &str) -> Result<Vec<(String, String)>, String> {
    // a file saved by Windows tools may start with a byte order mark
    let v: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}').trim())
        .map_err(|e| format!("give the answers as JSON: [{{\"question\": \"2\", \"answer\": \"...\"}}] ({e})"))?;
    let as_text = |x: &serde_json::Value| match x {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let pairs: Vec<(String, String)> = match &v {
        serde_json::Value::Object(m) => m.iter().filter_map(|(q, a)| Some((q.clone(), as_text(a)?))).collect(),
        serde_json::Value::Array(items) => {
            items.iter().filter_map(|i| Some((as_text(&i["question"])?, as_text(&i["answer"])?))).collect()
        }
        _ => Vec::new(),
    };
    if pairs.is_empty() {
        return Err("no answers in it: [{\"question\": \"2\", \"answer\": \"...\"}]".into());
    }
    Ok(pairs)
}

/// Keeps a question for the user.
pub fn keep(cx: &Context, question: &str) -> Result<()> {
    let project = cx.need_project()?;
    let mut question = question.trim().to_string();
    if question.is_empty() {
        return Err(fail(USAGE, "say the question: pg write --ask \"...\""));
    }
    let warning = super::mask_all(std::iter::once(&mut question));
    let (_, added) = update_note(project, plan::FILE, |n, exists, _| {
        new_note(n, exists, project);
        Ok(plan::add_question(n, &question))
    })?;
    let kept = plan::one_line(&question);
    let number = plan::questions(&read(project)).iter().position(|q| q.answer.is_none() && q.text == kept);
    match (added, number) {
        (true, Some(i)) => {
            println!("ok question {} (it shows in the brief until pg write --answer {} \"<the answer>\")", i + 1, i + 1)
        }
        _ => println!("ok already asked: question {}", number.map(|i| i + 1).unwrap_or(0)),
    }
    if let Some(w) = warning {
        println!("{w}");
    }
    Ok(())
}

/// The user's answer to one question (its number or words only it has).
pub fn answer(cx: &Context, question: &str, answer: &str, cx_why: Option<&str>) -> Result<()> {
    let project = cx.need_project()?;
    // a question of pg's autonomous mode: p<n>, answered yes or no
    if let Some(n) = question.trim().strip_prefix('p').and_then(|n| n.parse::<i64>().ok()) {
        // "no: the attachments part is not done": yes or no, then the reason
        let text = answer.trim();
        let (word, why) = match text.split_once(|c: char| c == ':' || c == ',' || c.is_whitespace()) {
            Some((w, rest)) => (w, Some(rest.trim().trim_start_matches([':', ',']).trim())),
            None => (text, None),
        };
        let yes = match word.to_lowercase().as_str() {
            "yes" | "y" | "evet" => true,
            "no" | "n" | "hayır" | "hayir" => false,
            _ => {
                return Err(fail(
                    USAGE,
                    format!("answer p{n} with yes or no, and why: pg write --answer p{n} \"no: ...\""),
                ));
            }
        };
        let why = why.filter(|w| !w.is_empty()).or(cx_why);
        let said = crate::decide::answer(&cx.home, project, n, yes, why).map_err(|e| fail(USAGE, e.to_string()))?;
        println!("{said}");
        return Ok(());
    }
    let mut text = answer.trim().to_string();
    if text.is_empty() {
        return Err(fail(USAGE, "say the answer: pg write --answer <number> \"...\""));
    }
    let warning = super::mask_all(std::iter::once(&mut text));
    let (_, result) = update_note(project, plan::FILE, |n, exists, _| {
        new_note(n, exists, project);
        Ok(plan::answer(n, question, &text))
    })?;
    match result {
        Ok(q) => println!("ok answered: {q}"),
        Err(0) => {
            return Err(fail(NOT_FOUND, format!("no open question {question:?} (pg steps lists them)")));
        }
        Err(k) => {
            return Err(fail(USAGE, format!("{k} open questions have {question:?}: give its number (pg steps)")));
        }
    }
    if let Some(w) = warning {
        println!("{w}");
    }
    let left = plan::questions(&read(project)).iter().filter(|q| q.answer.is_none()).count();
    if left > 0 {
        println!("still waiting on the user: {left} (pg steps)");
    }
    Ok(())
}

/// Many answers in one write: each answered or said why not, by number
/// as the questions were before (an answer does not renumber them).
pub fn answer_many(project: &Project, json: &str) -> Result<()> {
    let text = match json.trim() {
        "-" => {
            let mut t = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut t)?;
            t
        }
        j if !j.starts_with(['[', '{']) && std::path::Path::new(j).is_file() => {
            files::read_text(std::path::Path::new(j))?
        }
        j => j.to_string(),
    };
    let mut pairs = answers_of(&text).map_err(|e| fail(USAGE, e))?;
    let warning = super::mask_all(pairs.iter_mut().map(|(_, a)| a));
    let (_, results) = update_note(project, plan::FILE, |n, exists, _| {
        new_note(n, exists, project);
        Ok(pairs.iter().map(|(q, a)| plan::answer(n, q, a)).collect::<Vec<_>>())
    })?;
    let mut failed = 0;
    for ((q, _), r) in pairs.iter().zip(&results) {
        match r {
            Ok(text) => println!("ok answered: {text}"),
            Err(0) => {
                failed += 1;
                println!("not answered: no open question {q:?} (pg steps lists them)");
            }
            Err(k) => {
                failed += 1;
                println!("not answered: {k} open questions have {q:?}: give its number");
            }
        }
    }
    if let Some(w) = warning {
        println!("{w}");
    }
    let left = plan::questions(&read(project)).iter().filter(|q| q.answer.is_none()).count();
    if left > 0 {
        println!("still waiting on the user: {left} (pg steps)");
    }
    if failed == pairs.len() {
        return Err(fail(NOT_FOUND, "none of them answered (above)"));
    }
    Ok(())
}

/// The questions as lines: the open ones (and the answered ones too with
/// `all`), numbered; empty when there are none to show.
pub fn lines(project: &Project, all: bool) -> Vec<String> {
    let qs = plan::questions(&read(project));
    let open = qs.iter().filter(|q| q.answer.is_none()).count();
    if qs.is_empty() || (open == 0 && !all) {
        return Vec::new();
    }
    let mut out = vec![format!(
        "waiting on the user: {open}{} (answered: pg write --answer <number> \"...\")",
        if all { format!(", {} answered", qs.len() - open) } else { String::new() }
    )];
    for (i, q) in qs.iter().enumerate() {
        match &q.answer {
            None => out.push(format!("? {}. {}", i + 1, q.text)),
            Some(ans) if all => out.push(format!("✓ {}. {} → {ans}", i + 1, q.text)),
            Some(_) => {}
        }
    }
    out
}

fn read(project: &Project) -> Note {
    files::read_text(&project.note_file(plan::FILE)).map(|t| Note::parse(&t)).unwrap_or_default()
}

fn new_note(n: &mut Note, exists: bool, project: &Project) {
    if !exists {
        n.props.set_text("type", Kind::Project.as_str());
        n.props.set_text("title", project.name.clone());
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/ask.rs"]
mod tests;
