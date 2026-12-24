//! pg find "<topic>" --summary: where a topic stands now, on one page. Made
//! from the records each time, so it is never behind them: what holds
//! (decisions, rules), what is open (steps, questions), what is known to go
//! wrong, and the notes to read further. What was replaced is left out and
//! counted.

use crate::note::Kind;
use crate::output::{Budget, count, one_line};
use crate::project::{Project, files, plan};
use crate::search::{self, Hit};
use anyhow::Result;

/// Records of a kind listed.
const EACH: usize = 8;
/// A record this far below the best of its kind is about something else.
const NEAR: f64 = 0.45;
/// Of a topic's words, those a step or a question must hold.
const HALF: usize = 2;

pub fn print(project: &Project, query: &str, mut hits: Vec<Hit>, budget: usize) -> Result<()> {
    let mut b = Budget::new(budget);
    let before = hits.len();
    hits.retain(|h| h.status.is_current());
    let replaced = before - hits.len();
    let best = hits.first().map_or(0.0, |h| h.score);
    hits.retain(|h| h.score >= best * NEAR);
    b.add(&format!("ok {query:?} in {} as it stands", project.name));

    let of = |kind: Kind| hits.iter().filter(move |h| h.kind == kind);
    let title = |h: &Hit| h.props.as_ref().and_then(|p| p["title"].as_str()).unwrap_or_default().to_string();
    let mut decisions: Vec<(String, String)> = Vec::new();
    for h in of(Kind::Decision) {
        if decisions.iter().any(|(id, _)| *id == h.id) {
            continue;
        }
        let said = h.decision.as_deref().unwrap_or(&h.text);
        let date = h.props.as_ref().and_then(|p| p["date"].as_str()).map(|d| format!(" ({d})")).unwrap_or_default();
        decisions.push((h.id.clone(), format!("- {}{date}: {}", h.id, one_line(said, 220))));
    }
    let list = |head: &str, lines: Vec<String>, b: &mut Budget| {
        if lines.is_empty() {
            return;
        }
        let more = lines.len().saturating_sub(EACH);
        b.add(head);
        for l in lines.iter().take(EACH) {
            b.add(l);
        }
        if more > 0 {
            b.add(&format!("- +{more} more: pg find {query:?}"));
        }
    };
    list("Decided:", decisions.into_iter().map(|d| d.1).collect(), &mut b);
    list("Rules:", of(Kind::Rule).map(|h| format!("- {}: {}", h.id, one_line(&h.text, 200))).collect(), &mut b);

    // the plan's own part, by the topic's words: every search result of the
    // project note is one long piece
    let words = search::query::words(query);
    let about = |text: &str| {
        let text = text.to_lowercase();
        let held = words.iter().filter(|w| text.contains(w.as_str())).count();
        held > 0 && held * HALF >= words.len()
    };
    let note =
        files::read_text(&project.note_file(plan::FILE)).map(|t| crate::note::Note::parse(&t)).unwrap_or_default();
    let steps = plan::steps(&note);
    let mut open: Vec<String> = plan::in_order(&steps)
        .into_iter()
        .filter(|(_, s)| about(&s.text))
        .map(|(n, s)| format!("- step {n}: {}", one_line(&s.text, 160)))
        .collect();
    open.extend(
        plan::questions(&note)
            .iter()
            .enumerate()
            .filter(|(_, q)| q.answer.is_none() && about(&q.text))
            .map(|(i, q)| format!("- question {}: {}", i + 1, one_line(&q.text, 160))),
    );
    list("Open:", open, &mut b);

    let mut seen = Vec::new();
    let mut once = |h: &&Hit| {
        let new = !seen.contains(&h.path);
        seen.push(h.path.clone());
        new
    };
    let errors = of(Kind::Error).filter(&mut once).map(|h| format!("- {}: {}", h.id, one_line(&title(h), 140)));
    list("Goes wrong:", errors.collect(), &mut b);
    let notes = hits
        .iter()
        .filter(|h| !matches!(h.kind, Kind::Decision | Kind::Rule | Kind::Error | Kind::Project))
        .filter(&mut once)
        .map(|h| format!("- {}: {}", h.id, h.path.trim_end_matches(".md")));
    list("Notes:", notes.collect(), &mut b);

    let name = project.name.clone();
    for (_, one, other) in search::evidence::possible_conflicts(hits.iter().map(|h| (&name, h))) {
        b.add(&format!(
            "{one} and {other} say different things on the same subject: ask which holds, then pg write --decision \"...\" --supersedes <the other>"
        ));
    }
    if replaced > 0 {
        b.add(&format!("({} replaced since, left out)", count(replaced as i64, "record")));
    }
    print!("{}", b.out);
    Ok(())
}
