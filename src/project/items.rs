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
    parse_date(g)?;
    Some(g[..10].to_string())
}

/// Days from today to a due date (negative: past).
pub fn days_left(due: &str) -> Option<i64> {
    let at = parse_date(due)?;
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

/// Puts a table back in place of the one it was read from, its columns
/// aligned as they were (`:--:`).
pub fn replace(body: &str, old: &Table, new: &Table) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let mut out: Vec<String> = lines[..old.start].iter().map(|l| l.to_string()).collect();
    let mut table = render(new);
    let was = cells(lines.get(old.start + 1).copied().unwrap_or(""));
    let rule: Vec<String> = cells(&table[1])
        .iter()
        .enumerate()
        .map(|(k, dashes)| {
            let mark = |on: bool| if on { ":" } else { "-" };
            let (left, right) = was.get(k).map_or((false, false), |w| (w.starts_with(':'), w.ends_with(':')));
            format!("{}{}{}", mark(left), &dashes[2..], mark(right))
        })
        .collect();
    table[1] = format!("|{}|", rule.join("|"));
    out.extend(table);
    out.extend(lines[old.end + 1..].iter().map(|l| l.to_string()));
    let mut s = out.join("\n");
    if body.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// A column by its name (any case) or its number (from 1).
pub fn column(t: &Table, which: &str) -> Option<usize> {
    let w = which.trim();
    if let Ok(n) = w.parse::<usize>() {
        return (n >= 1 && n <= t.header.len()).then_some(n - 1);
    }
    t.header.iter().position(|h| h.trim_matches('*').eq_ignore_ascii_case(w))
}

/// A cell as a number: "1.200,50", "1,200.50", "₺1200", "-3", "12%".
pub fn number(cell: &str) -> Option<f64> {
    let kept: String = cell.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-')).collect();
    if kept.is_empty() || !kept.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    // the last of '.' and ',' with 1-2 digits after it is the decimal mark
    let last = kept.rfind(['.', ',']);
    let normal = match last {
        // (or with a lone 0 before it: "0.125" groups no thousands)
        Some(i) if kept.len() - i - 1 <= 2 || matches!(&kept[..i], "0" | "-0" | "") => {
            let (int, frac) = kept.split_at(i);
            format!("{}.{}", int.replace(['.', ','], ""), &frac[1..])
        }
        _ => kept.replace(['.', ','], ""),
    };
    normal.parse().ok()
}

/// Whether a number cell writes its decimals after a comma ("1.200,50").
pub fn decimal_comma(cell: &str) -> bool {
    let kept: String = cell.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',')).collect();
    kept.rfind(',')
        .is_some_and(|i| (kept.len() - i - 1 <= 2 || &kept[..i] == "0") && kept.rfind('.').is_none_or(|d| d < i))
}

/// A row that is a total pg wrote: its first cell "**Total**" (with the
/// sum after it when that is the column summed).
pub fn is_total(row: &[String]) -> bool {
    row.first().is_some_and(|c| c.starts_with("**Total**"))
}

/// A number as a cell: no ".0" for whole numbers.
pub fn cell_of(n: f64) -> String {
    if (n - n.round()).abs() < 1e-9 { format!("{}", n.round() as i64) } else { format!("{n:.2}") }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/project/items.rs"]
mod tests;
