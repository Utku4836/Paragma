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
pub fn answer(cx: &Context, question: &str, answer: &str) -> Result<()> {
    let project = cx.need_project()?;
    if question.trim().strip_prefix('p').is_some_and(|n| n.parse::<i64>().is_ok()) {
        return Err(fail(
            NOT_FOUND,
            "questions named p<n> were the autonomous mode's, out of pg since 1.1: nothing waits on them (pg steps lists the open questions)",
        ));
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
