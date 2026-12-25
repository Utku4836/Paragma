//! What personal memory has for the moment: a card at the start of every
//! conversation, a note close to a message, a rule right before the action
//! it is about, and what waits for the owner's word. Read on this computer
//! only. A note says when it matters by its tags: "before commit" (the
//! word a command holds), "must" (that action stops once until it is read).

use super::{Label, Origin, Personal, Preference};
use crate::embed;
use crate::output::one_line;
use crate::project::Home;
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashSet;

/// The categories a new personal memory starts with; the owner renames
/// them, the agent adds below them ("Preferences/Writing").
pub const CATEGORIES: &[&str] = &["About me", "Preferences", "Rules", "Open topics", "Observations"];
/// Notes in this category (and below it) are never given unasked.
pub const PRIVATE: &str = "Private";
pub const BEFORE: &str = "before ";
pub const MUST: &str = "must";
/// A note this close to the message is worth giving.
const SPEAK: f32 = 0.42;
/// ... and this close, when personal memory itself was asked.
pub const ASKED: f32 = 0.30;
/// Personal notes named beside the results of a project's search.
const BESIDE: usize = 2;
/// Two notes this close say the same.
pub const SAME: f32 = 0.88;
/// ... or are on the same subject: worth a look before a second one is kept.
pub const SUBJECT: f32 = 0.60;
const LINE: usize = 160;
/// A guess older than this is asked about.
const GUESS_DAYS: i64 = 14;

/// Vectors by the digest of their text, for this computer; no text in it.
fn vectors(home: &Home, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    let path = home.root.join("user-vectors.db");
    let db = Connection::open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    db.busy_timeout(std::time::Duration::from_millis(500))?;
    db.execute_batch(embed::store::SCHEMA)?;
    embed::store::vectors(&db, texts)
}

/// The notes an agent may get without asking.
fn open_ones(p: &Personal) -> impl Iterator<Item = &Preference> {
    p.records.iter().filter(|r| !r.category.split('/').next().unwrap_or("").eq_ignore_ascii_case(PRIVATE))
}

fn said(r: &Preference) -> String {
    match &r.title {
        Some(t) if !r.text.contains(t.as_str()) => format!("{t}. {}", r.text),
        _ => r.text.clone(),
    }
}

/// How close each note is to a text, closest first.
pub fn near<'a>(home: &Home, p: &'a Personal, text: &str) -> Result<Vec<(f32, &'a Preference)>> {
    if p.records.is_empty() || text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mine = embed::ask(text);
    let all = vectors(home, &p.records.iter().map(said).collect::<Vec<_>>())?;
    let mut out: Vec<_> = p.records.iter().zip(&all).map(|(r, v)| (embed::similarity(&mine, v), r)).collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    Ok(out)
}

/// The notes a search of a project's memory is also about, as lines.
pub fn asked(home: &Home, query: &str) -> Result<Vec<String>> {
    let p = Personal::load(home)?;
    Ok(near(home, &p, query)?
        .into_iter()
        .take_while(|(close, _)| *close >= SPEAK)
        .filter(|(_, r)| open_ones(&p).any(|o| o.id == r.id))
        .take(BESIDE)
        .map(|(_, r)| line(r))
        .collect())
}

pub fn has(r: &Preference, tag: &str) -> bool {
    r.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
}

/// "- p3 (preference): Short answers." A guess is named as one.
pub fn line(r: &Preference) -> String {
    let guess = if r.origin == Origin::Inferred { ", an agent's guess, not the user's word" } else { "" };
    format!("- p{} ({}{guess}): {}", r.id, r.category, one_line(&said(r), LINE))
}

/// The note closest to a message, when close enough and not told yet.
pub fn for_message(home: &Home, told: &HashSet<String>, message: &str) -> Result<Option<(String, String, f32)>> {
    let p = Personal::load(home)?;
    let found = near(home, &p, message)?
        .into_iter()
        .take_while(|(close, _)| *close >= SPEAK)
        .filter(|(_, r)| open_ones(&p).any(|o| o.id == r.id))
        .find(|(_, r)| !told.contains(&format!("p{}", r.id)));
    Ok(found.map(|(close, r)| (format!("p{}", r.id), line(r), close)))
}

/// A command without the text it only carries: a here-document's body and
/// quoted strings are a file or a message, not what is run. What `sh -c`
/// and the like take in quotes is.
fn spoken(command: &str) -> String {
    let mut out = String::new();
    let mut ends: Vec<String> = Vec::new();
    let mut quote: Option<(char, bool)> = None;
    for line in command.split_inclusive('\n') {
        if let Some(end) = ends.first() {
            if line.trim() == end {
                ends.remove(0);
            }
            continue;
        }
        let mut before = ' ';
        for (i, c) in line.char_indices() {
            match quote {
                Some((q, _)) if c == q && before != '\\' => quote = None,
                Some((_, run)) => out.extend(run.then_some(c)),
                None if matches!(c, '\'' | '"') && before != '\\' => {
                    let script = out
                        .split_whitespace()
                        .last()
                        .is_some_and(|w| w.starts_with('-') && !w.starts_with("--") && w.ends_with('c'));
                    // these run what they are given as a command
                    let first = out.rsplit([';', '&', '|', '\n', '(']).next().and_then(|s| s.split_whitespace().next());
                    let run = script || first.is_some_and(|w| ["eval", "ssh", "watch"].contains(&w));
                    quote = Some((c, run));
                    out.push(' ');
                }
                None => {
                    if c == '<' && before == '<' && !line[i + 1..].starts_with('<') && !line[..i - 1].ends_with('<') {
                        let word = line[i + 1..].trim_start_matches('-').trim_start();
                        let end: String = word
                            .trim_start_matches(['\'', '"', '\\'])
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        ends.extend((!end.is_empty()).then_some(end));
                    }
                    out.push(c);
                }
            }
            before = if before == '\\' && c == '\\' { ' ' } else { c };
        }
    }
    out
}

/// Notes to read before a command: tagged "before <word>", the word among
/// the command's own. With each, whether it must be read first.
pub fn before(home: &Home, told: &HashSet<String>, command: &str) -> Result<Vec<(String, String, bool)>> {
    let p = Personal::load(home)?;
    // each command of the line, as its words
    let commands: Vec<Vec<String>> = spoken(command)
        .split([';', '&', '|', '\n'])
        .map(|c| {
            c.split(|c: char| !c.is_alphanumeric() && c != '-')
                .filter(|w| !w.is_empty() && !w.starts_with('-'))
                .map(str::to_lowercase)
                .collect()
        })
        .collect();
    // "git push": its words in their order, whatever stands between
    let holds = |said: &str| {
        let said = said.to_lowercase();
        commands.iter().any(|c| {
            let mut words = c.iter();
            !said.trim().is_empty() && said.split_whitespace().all(|w| words.any(|x| x == w))
        })
    };
    Ok(open_ones(&p)
        .filter(|r| r.origin == Origin::Stated && !told.contains(&format!("p{}", r.id)))
        .filter(|r| r.tags.iter().filter_map(|t| t.strip_prefix(BEFORE)).any(&holds))
        .map(|r| (format!("p{}", r.id), line(r), has(r, MUST)))
        .collect())
}

/// The owner in a few lines, for the start of a conversation: rules, what
/// they prefer, who they are, then open topics, the newest first in each;
/// a rule that comes right before its command anyway goes last. Measured on
/// ten facts: a message seldom resembles the preference it calls for
/// ("install a recorder", "official packages first"), so what fits is
/// given here, and the rest is named by its subject. Guesses are not in it.
pub fn card(home: &Home, tokens: usize) -> Result<Vec<String>> {
    let p = Personal::load(home)?;
    let place = |r: &Preference| {
        let top = r.category.split('/').next().unwrap_or("");
        if r.tags.iter().any(|t| t.starts_with(BEFORE)) {
            return 5;
        }
        match CATEGORIES.iter().position(|c| c.eq_ignore_ascii_case(top)) {
            _ if has(r, MUST) => 0,
            Some(2) => 1,
            Some(0) => 3,
            Some(3) => 4,
            _ => 2,
        }
    };
    let mut known: Vec<&Preference> = open_ones(&p).filter(|r| r.origin == Origin::Stated).collect();
    known.sort_by_key(|r| (place(r), std::cmp::Reverse((r.updated, r.id))));
    let mut left = tokens;
    let mut take: Vec<&Preference> = Vec::new();
    // one open topic keeps a place: it is what the owner may ask about
    let topic = known.iter().find(|r| place(r) == 4);
    if let Some(t) = topic {
        left = left.saturating_sub(crate::output::tokens(&line(t)));
    }
    for r in &known {
        let first = topic.is_some_and(|t| t.id == r.id);
        let cost = if first { 0 } else { crate::output::tokens(&line(r)) };
        if cost <= left {
            left -= cost;
            take.push(r);
        }
    }
    let mut out: Vec<String> = take.iter().map(|r| line(r)).collect();
    let rest = known.iter().filter(|r| !take.iter().any(|t| t.id == r.id));
    let mut subjects: Vec<(&str, usize)> = Vec::new();
    for r in rest {
        match subjects.iter_mut().find(|s| s.0 == r.category) {
            Some(s) => s.1 += 1,
            None => subjects.push((&r.category, 1)),
        }
    }
    if !subjects.is_empty() {
        let named: Vec<String> = subjects.iter().map(|(c, n)| format!("{c} ({n})")).collect();
        out.push(format!("more, before work it may concern: pg ls --user \"<category>\": {}", named.join(", ")));
    }
    Ok(out)
}

/// What could be tidier: guesses waiting for the owner's word, notes that
/// say the same. Nothing changes by itself.
pub fn upkeep(home: &Home, now: i64) -> Result<Vec<String>> {
    let p = Personal::load(home)?;
    let mut out = Vec::new();
    for r in p.records.iter().filter(|r| r.origin == Origin::Inferred && now - r.updated > GUESS_DAYS * 86_400) {
        out.push(format!(
            "p{} is a guess: {} (right: pg write --confirm p{}; wrong: pg rm --user p{})",
            r.id,
            one_line(&said(r), 100),
            r.id,
            r.id
        ));
    }
    let all = vectors(home, &p.records.iter().map(said).collect::<Vec<_>>())?;
    for (i, a) in p.records.iter().enumerate() {
        for (j, b) in p.records.iter().enumerate().skip(i + 1) {
            if embed::similarity(&all[i], &all[j]) >= SAME {
                out.push(format!("p{} and p{} say the same: keep one (pg rm --user p{})", a.id, b.id, a.id));
            }
        }
    }
    Ok(out)
}

/// The tags of a note, made when they are new.
pub fn tags(p: &mut Personal, before: Option<&str>, must: bool) -> Result<Vec<String>> {
    let mut wanted: Vec<String> = Vec::new();
    for word in before.unwrap_or("").split(',').map(str::trim).filter(|w| !w.is_empty()) {
        wanted.push(format!("{BEFORE}{}", word.to_lowercase()));
    }
    if must {
        wanted.push(MUST.into());
    }
    for t in &wanted {
        if p.resolve(Label::Tag, t).is_err() {
            p.add_label(Label::Tag, t)?;
        }
    }
    p.tags_for(&wanted)
}

#[cfg(test)]
mod tests {
    use super::spoken;

    #[test]
    fn a_command_is_what_runs_not_the_text_it_carries() {
        for (command, has) in [
            ("git commit -m 'fix'", true),
            ("cd x && git add -A && git commit -qm \"a \\\"b\\\" c\"", true),
            ("bash -c 'git commit -m x'", true),
            ("sh -lc \"git commit\"", true),
            ("cat > a.md <<'E'\nhow to commit\nE\ngit commit", true),
            ("cat > a.md <<'E'\nhow to commit\nE\nls", false),
            ("cat <<-EOF | wc\ncommit\nEOF", false),
            ("echo \"commit later\"", false),
            ("grep -rn 'commit' src", false),
            ("cat <<< commit", true),
        ] {
            assert_eq!(spoken(command).contains("commit"), has, "{command}: {:?}", spoken(command));
        }
    }
}
