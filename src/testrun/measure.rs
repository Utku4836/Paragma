//! The numbers a command prints, kept under a name: `pg run --measure
//! "frame time" -- ./bench`. A note of the project holds them, the latest
//! first, so before and after are read by people and agents alike, on every
//! computer.
//!
//! A number counts when it has a unit ("12.3 ms", "87%") or a name right
//! before it ("frames: 60", "mem=413"). What it is called is the text before
//! it on its line; nothing is read from the words themselves.

use regex::Regex;
use std::sync::OnceLock;

/// Numbers kept of one run.
const VALUES: usize = 40;
/// Runs kept in the note.
const RUNS: usize = 20;
/// Characters of a number's name.
const NAME: usize = 60;
/// A change below this share says nothing: runs differ by it on their own.
const SAME: f64 = 0.05;

#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    pub name: String,
    pub number: f64,
    pub unit: String,
}

/// The numbers of an output, in order, each name once.
pub fn read(output: &str) -> Vec<Value> {
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    let number = NUMBER.get_or_init(|| {
        Regex::new(r"(-?\d{1,3}(?:,\d{3})+(?:\.\d+)?|-?\d+(?:[.,]\d+)?)(\s?(?:ns|µs|us|ms|s|KiB|MiB|GiB|kB|KB|MB|GB|fps|Hz|%)(?:/s)?)?").unwrap()
    });
    let mut out: Vec<Value> = Vec::new();
    for line in output.lines().filter(|l| l.len() < 1000) {
        let mut from = 0;
        for c in number.captures_iter(line) {
            let (whole, digits) = (c.get(0).unwrap(), c.get(1).unwrap());
            let before = &line[..whole.start()];
            let after = &line[whole.end()..];
            // part of a word, a version, a date, a time or a path
            if before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '/' | '-' | '#'))
                || after.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '/' | '-'))
                || after.strip_prefix([':', '.', ',']).is_some_and(|a| a.starts_with(|c: char| c.is_ascii_digit()))
                || (before.ends_with(':') && before[..before.len() - 1].ends_with(|c: char| c.is_ascii_digit()))
            {
                continue;
            }
            let unit = c.get(2).map_or("", |u| u.as_str().trim());
            let named = before.trim_end().ends_with([':', '=']);
            let label = clean(&line[from..whole.start()]);
            from = whole.end();
            if (unit.is_empty() && !named) || !label.chars().any(char::is_alphabetic) {
                continue;
            }
            let Ok(number) = plain(digits.as_str()).parse::<f64>() else { continue };
            let mut name = label.clone();
            let mut n = 2;
            while out.iter().any(|v| v.name == name) {
                name = format!("{label} ({n})");
                n += 1;
            }
            out.push(Value { name, number, unit: unit.to_string() });
            if out.len() == VALUES {
                return out;
            }
        }
    }
    out
}

/// "1,250" is a thousand and more, "1,9" is not quite two.
fn plain(digits: &str) -> String {
    let groups =
        digits.split_once(',').is_some_and(|(_, rest)| rest.split(['.', ',']).next().is_some_and(|g| g.len() == 3));
    if groups { digits.replace(',', "") } else { digits.replace(',', ".") }
}

/// A name without the marks round it, its end kept when it is long: that is
/// the part next to the number.
fn clean(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let words = words.trim_matches(|c: char| !c.is_alphanumeric() && c != ')' && c != '(');
    let skip = words.chars().count().saturating_sub(NAME);
    crate::record::secrets::mask(&words.chars().skip(skip).collect::<String>()).0.trim().to_string()
}

fn shown(v: &Value) -> String {
    format!("{}{}{}", v.number, if v.unit.is_empty() || v.unit == "%" { "" } else { " " }, v.unit)
}

/// The runs a note holds, the latest first: heading and values.
fn runs(body: &str) -> Vec<(String, Vec<Value>)> {
    let mut out: Vec<(String, Vec<Value>)> = Vec::new();
    for line in body.lines() {
        if let Some(h) = line.strip_prefix("## ") {
            out.push((h.trim().to_string(), Vec::new()));
        } else if let Some((name, rest)) = line.strip_prefix("- ").and_then(|l| l.rsplit_once(": "))
            && let Some((_, values)) = out.last_mut()
        {
            let end = rest.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-'))).unwrap_or(rest.len());
            if let Ok(number) = rest[..end].parse() {
                values.push(Value { name: name.to_string(), number, unit: rest[end..].trim().to_string() });
            }
        }
    }
    out
}

/// A note's body with a run put first, and what to say of it: each number
/// against the last run's.
pub fn add(body: &str, heading: &str, values: &[Value]) -> (String, Vec<String>) {
    let earlier = runs(body);
    let mut said = Vec::new();
    match earlier.first() {
        None => said.extend(values.iter().map(|v| format!("  {}: {}", v.name, shown(v)))),
        Some((when, before)) => {
            said.push(format!("  against {when}:"));
            let mut same = 0;
            for v in values {
                match before.iter().find(|b| b.name == v.name && b.unit == v.unit) {
                    Some(b) if (v.number - b.number).abs() <= b.number.abs() * SAME => same += 1,
                    Some(b) => {
                        let change = if b.number == 0.0 {
                            String::new()
                        } else {
                            format!(" ({:+.0}%)", (v.number - b.number) / b.number.abs() * 100.0)
                        };
                        said.push(format!("  {}: {} -> {}{change}", v.name, b.number, shown(v)));
                    }
                    None => said.push(format!("  {}: {} (new)", v.name, shown(v))),
                }
            }
            if same > 0 {
                said.push(format!("  the same within {:.0}%: {same} of {}", SAME * 100.0, values.len()));
            }
            let gone = before.iter().filter(|b| !values.iter().any(|v| v.name == b.name)).count();
            if gone > 0 {
                said.push(format!("  no longer printed: {gone}"));
            }
        }
    }
    // what a person wrote above the runs stays there
    let above = body.split("\n## ").next().filter(|a| !a.starts_with("## ")).unwrap_or_default().trim();
    let mut out = if above.is_empty() { String::new() } else { format!("{above}\n\n") };
    let now = (heading.to_string(), values.to_vec());
    for (h, values) in std::iter::once(&now).chain(&earlier).take(RUNS) {
        out.push_str(&format!("## {h}\n"));
        for v in values {
            out.push_str(&format!("- {}: {}\n", v.name, shown(v)));
        }
        out.push('\n');
    }
    (format!("{}\n", out.trim_end()), said)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(output: &str) -> Vec<(String, f64, String)> {
        read(output).into_iter().map(|v| (v.name, v.number, v.unit)).collect()
    }

    #[test]
    fn numbers_with_a_unit_or_a_name_are_read() {
        let v = names("drag        8.9 ms cpu, 11.4 ms a frame\nframes: 60\nmem=413 (787)\nidle cpu 13.0%");
        let is = |i: usize, n: &str, x: f64, u: &str| assert_eq!(v[i], (n.to_string(), x, u.to_string()));
        is(0, "drag", 8.9, "ms");
        is(1, "cpu", 11.4, "ms");
        is(2, "frames", 60.0, "");
        is(3, "mem", 413.0, "");
        is(4, "idle cpu", 13.0, "%");
        assert_eq!(v.len(), 5);
    }

    #[test]
    fn versions_dates_times_and_paths_are_no_measurements() {
        for text in ["pg v2.0.1", "at 2026-12-24 04:10:33", "src/a.rs:12:5 warning", "sha256 9f3a", "42", "port:80/tcp"]
        {
            assert_eq!(names(text), [], "{text}");
        }
    }

    #[test]
    fn a_run_is_put_first_and_told_against_the_last() {
        let one = read("open 20 ms\nsave 5 ms");
        let (body, said) = add("Why we measure.\n", "Monday", &one);
        assert_eq!(said, ["  open: 20 ms", "  save: 5 ms"]);
        let two = read("open 10 ms\nsave 5.1 ms\nclose 1 ms");
        let (body, said) = add(&body, "Tuesday", &two);
        assert_eq!(
            said,
            ["  against Monday:", "  open: 20 -> 10 ms (-50%)", "  close: 1 ms (new)", "  the same within 5%: 1 of 3"]
        );
        assert!(body.starts_with("Why we measure.\n\n## Tuesday\n- open: 10 ms\n"), "{body}");
        assert!(body.contains("## Monday\n- open: 20 ms\n- save: 5 ms\n"), "{body}");
        let mut b = body;
        for i in 0..30 {
            b = add(&b, &format!("run {i}"), &two).0;
        }
        assert_eq!(b.matches("## ").count(), RUNS);
        assert!(b.starts_with("Why we measure."));
    }
}
