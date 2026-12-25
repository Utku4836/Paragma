//! What notes hold besides their text: to-dos (`- [ ] ...` lines), a due
//! date (the `due` property) and Markdown tables. Read and changed by their
//! form only, in any language: a checkbox, a date, a row of `|`.

use crate::output::{now, parse_date};

/// A to-do in a note: its number among the note's checkboxes (from 1,
/// done ones counted, so a number stays while others are closed), whether
/// done, its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Todo {
    pub number: usize,
    pub done: bool,
    pub text: String,
}

/// The checkbox line's parts: (its indent, done, text).
fn checkbox(line: &str) -> Option<(&str, bool, &str)> {
    let t = line.trim_start();
    let rest = t.strip_prefix(['-', '*', '+'])?.strip_prefix(" [")?;
    let done = match rest.chars().next()? {
        ' ' => false,
        'x' | 'X' => true,
        _ => return None,
    };
    let text = rest[1..].strip_prefix("] ")?;
    Some((&line[..line.len() - t.len()], done, text))
}

/// The to-dos of a note's body, outside code blocks.
pub fn todos(body: &str) -> Vec<Todo> {
    crate::note::marked(body)
        .filter(|(_, plain)| *plain)
        .filter_map(|(line, _)| checkbox(line))
        .enumerate()
        .map(|(i, (_, done, text))| Todo { number: i + 1, done, text: text.trim().to_string() })
        .collect()
}

/// Ticks off (or opens again) the to-do with this number: its text, or
/// None when there is no such to-do.
pub fn set_todo(body: &mut String, number: usize, done: bool) -> Option<String> {
    let mut seen = 0;
    let mut text = None;
    let mut lines: Vec<String> = Vec::new();
    for (line, plain) in crate::note::marked(body) {
        if let Some((indent, _, t)) = checkbox(line).filter(|_| plain) {
            seen += 1;
            if seen == number {
                text = Some(t.trim().to_string());
                lines.push(format!("{indent}- [{}] {t}", if done { "x" } else { " " }));
                continue;
            }
        }
        lines.push(line.to_string());
    }
    if text.is_some() {
        let ends = body.ends_with('\n');
        *body = lines.join("\n");
        if ends {
            body.push('\n');
        }
    }
    text
}

/// A due date as given: "2026-12-01", "+7d" (days from today), "+2w"
/// (weeks), or "none" to take it off (Some("")). None: not a date.
pub fn due_of(given: &str) -> Option<String> {
    let g = given.trim();
    if g.eq_ignore_ascii_case("none") || g == "-" {
        return Some(String::new());
    }
    if let Some(rest) = g.strip_prefix('+') {
        let (n, unit) = rest.split_at(rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len()));
        let n: i64 = n.parse().ok()?;
        let days = match unit {
            "" | "d" => n,
            "w" => n.checked_mul(7)?,
            _ => return None,
        };
        // (a hundred years: further is a slip of the hand)
        if days > 36_500 {
            return None;
        }
        return Some(crate::output::date(now() + days * 86_400));
    }
    due_day(g)?;
    Some(g.to_owned())
}

/// A due property is a whole calendar date, not a timestamp prefix.
/// Round-trip the civil day so e.g. February 30 does not become March.
pub(crate) fn due_day(value: &str) -> Option<i64> {
    let value = value.trim();
    if value.len() != 10 {
        return None;
    }
    let day = parse_date(value)?;
    // date() prints the year as a number. In the ten-byte input only
    // leading year zeroes may precede that spelling (e.g. 0004-02-29).
    let civil = crate::output::date(day);
    let padding = value.strip_suffix(civil.as_str())?;
    padding.bytes().all(|b| b == b'0').then_some(day)
}

/// Days from today to a due date (negative: past).
pub fn days_left(due: &str) -> Option<i64> {
    let at = due_day(due)?;
    let today = parse_date(&crate::output::date(now()))?;
    Some((at - today) / 86_400)
}

/// "in 3 days", "today", "2 days ago".
pub fn when(days: i64) -> String {
    match days {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        d if d > 0 => format!("in {d} days"),
        d => format!("{} days ago", -d),
    }
}

/// A Markdown table in a note: where its lines are, its header and rows.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    /// The first and the last line of it in the body.
    pub start: usize,
    pub end: usize,
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// A row's cells as written: `\\|` is a bar inside a cell and stays so.
pub fn cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let mut out = vec![String::new()];
    let mut escaped = false;
    for c in t.chars() {
        if c == '|' && !escaped {
            out.push(String::new());
            continue;
        }
        escaped = c == '\\' && !escaped;
        out.last_mut().expect("a cell").push(c);
    }
    if out.len() > 1 && out.last().is_some_and(|c| c.is_empty()) {
        out.pop(); // after the row's last bar
    }
    out.iter().map(|c| c.trim().to_string()).collect()
}

fn is_rule_line(line: &str) -> bool {
    let t = line.trim();
    t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// The first table of a body, or the first one under a heading
/// (`## Budget`) when one is named: in its section, not a later one's.
pub fn table(body: &str, under: Option<&str>) -> Option<Table> {
    let (lines, plain): (Vec<&str>, Vec<bool>) = crate::note::marked(body).unzip();
    let level = |i: usize| {
        let n = lines[i].chars().take_while(|c| *c == '#').count();
        (plain[i] && n > 0 && lines[i][n..].starts_with(' ')).then_some(n)
    };
    let (mut from, mut to) = (0, lines.len());
    if let Some(h) = under {
        let title = |i: usize| lines[i].trim_start_matches('#').trim().eq_ignore_ascii_case(h.trim());
        from = (0..to).find(|i| level(*i).is_some() && title(*i))?;
        let depth = level(from)?;
        to = (from + 1..to).find(|i| level(*i).is_some_and(|n| n <= depth)).unwrap_or(to);
    }
    let mut i = from;
    while i + 1 < to {
        if plain[i] && lines[i].trim_start().starts_with('|') && is_rule_line(lines[i + 1]) {
            let header = cells(lines[i]);
            let mut rows = Vec::new();
            let mut j = i + 2;
            while j < to && lines[j].trim_start().starts_with('|') {
                rows.push(cells(lines[j]));
                j += 1;
            }
            return Some(Table { start: i, end: j - 1, header, rows });
        }
        i += 1;
    }
    None
}

/// The table as lines, its columns lined up.
pub fn render(t: &Table) -> Vec<String> {
    let n = t.header.len().max(t.rows.iter().map(Vec::len).max().unwrap_or(0));
    let width = |k: usize| {
        std::iter::once(&t.header)
            .chain(t.rows.iter())
            .map(|r| r.get(k).map(|c| c.chars().count()).unwrap_or(0))
            .max()
            .unwrap_or(0)
            .max(3)
    };
    let widths: Vec<usize> = (0..n).map(width).collect();
    let line = |r: &Vec<String>| {
        let parts: Vec<String> = (0..n)
            .map(|k| {
                let c = r.get(k).map(String::as_str).unwrap_or("");
                format!("{c}{}", " ".repeat(widths[k] - c.chars().count()))
            })
            .collect();
        format!("| {} |", parts.join(" | "))
    };
    let mut out = vec![line(&t.header)];
    out.push(format!("|{}|", widths.iter().map(|w| "-".repeat(w + 2)).collect::<Vec<_>>().join("|")));
    out.extend(t.rows.iter().map(line));
    out
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/project/items.rs"]
mod tests;
