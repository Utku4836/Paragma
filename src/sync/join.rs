//! Two computers changed one file: both changes made to it, with what it was
//! before (`base`) when that is known. A note is joined by its properties and
//! its sections, a list line by line, an env file by its keys: what one side
//! took out stays out, what one side added is there, and a value only one
//! side changed is the changed one. Where both wrote the same line anew, both
//! lines stay and `clash` says so; a property or a key can hold only one
//! value, `lost` says that the other side's is not in the result.

use crate::note::{Props, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug, Default, PartialEq)]
pub struct Joined {
    pub text: String,
    /// Both sides rewrote the same lines: both are there.
    pub clash: bool,
    /// Something of the other side is not in the text.
    pub lost: bool,
    /// Rules of this computer that got another number: the other computer
    /// had given theirs to a rule of its own.
    pub renumbered: Vec<(String, String)>,
}

/// Whether a file is joined by its text at all.
pub fn is_text(rel: &str, versions: &[&[u8]]) -> bool {
    (rel.ends_with(".md") || rel.ends_with(".txt") || super::repo::is_env(rel))
        && versions.iter().all(|v| !v.contains(&0) && std::str::from_utf8(v).is_ok())
}

/// `here` and `there` joined.
pub fn join(rel: &str, base: Option<&str>, here: &str, there: &str) -> Joined {
    if super::repo::is_env(rel) {
        return env(base, here, there);
    }
    if !rel.ends_with(".md") {
        let (lines, clash) = lines(base.map(split).as_deref(), &split(here), &split(there));
        return Joined { text: ended(&lines), clash, ..Joined::default() };
    }
    let mut out = Joined::default();
    let mut here = here.to_string();
    if rel.rsplit('/').next() == Some(crate::record::RULES_FILE) {
        out.renumbered = room_for_rules(base, &mut here, there);
    }
    note(rel, base, &here, there, &mut out);
    out
}

fn split(text: &str) -> Vec<&str> {
    text.lines().collect()
}

fn ended<S: AsRef<str>>(lines: &[S]) -> String {
    lines.iter().map(|l| format!("{}\n", l.as_ref())).collect()
}

/// A note's properties and what is below them.
fn parts(text: &str) -> (Props, &str) {
    crate::note::split_props(text)
}

// ---------- lines ----------

/// For each line of `a`, the line of `b` it is (the longest run of lines
/// both have, in order).
fn same_lines(a: &[&str], b: &[&str]) -> Vec<Option<usize>> {
    let mut at = vec![None; a.len()];
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    for (i, slot) in at.iter_mut().enumerate().take(start) {
        *slot = Some(i);
    }
    for i in 0..end {
        at[a.len() - 1 - i] = Some(b.len() - 1 - i);
    }
    let (x, y) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    let w = y.len() + 1;
    let mut best = vec![0u32; (x.len() + 1) * w];
    for i in (0..x.len()).rev() {
        for j in (0..y.len()).rev() {
            best[i * w + j] = if x[i] == y[j] {
                best[(i + 1) * w + j + 1] + 1
            } else {
                best[(i + 1) * w + j].max(best[i * w + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < x.len() && j < y.len() {
        if x[i] == y[j] {
            at[start + i] = Some(start + j);
            i += 1;
            j += 1;
        } else if best[(i + 1) * w + j] >= best[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    at
}

/// What a side made of the base: which lines it kept, and what it put
/// before each of them (and at the end).
struct Side<'a> {
    kept: Vec<bool>,
    put: Vec<Vec<&'a str>>,
}

fn side<'a>(base: &[&str], now: &[&'a str]) -> Side<'a> {
    let at = same_lines(base, now);
    let mut put = Vec::with_capacity(base.len() + 1);
    let mut next = 0;
    for to in &at {
        match to {
            Some(j) => {
                put.push(now[next..*j].to_vec());
                next = j + 1;
            }
            None => put.push(Vec::new()),
        }
    }
    put.push(now[next..].to_vec());
    Side { kept: at.iter().map(Option::is_some).collect(), put }
}

/// Both sides' changes to a list of lines, and whether both rewrote the
/// same ones. Without a base, what both have is taken for it.
fn lines<'a>(base: Option<&[&'a str]>, here: &[&'a str], there: &[&'a str]) -> (Vec<&'a str>, bool) {
    if here == there {
        return (here.to_vec(), false);
    }
    let known_base = base.is_some();
    let common: Vec<&str>;
    let base = match base {
        Some(b) => b,
        None => {
            common = same_lines(here, there).iter().zip(here).filter(|(at, _)| at.is_some()).map(|(_, l)| *l).collect();
            &common
        }
    };
    let (a, b) = (side(base, here), side(base, there));
    let (mut out, mut clash) = (Vec::new(), false);
    // a stretch of lines one side or the other took out, with what was put
    // in around them
    let mut i = 0;
    while i <= base.len() {
        let mut j = i;
        while j < base.len() && !(a.kept[j] && b.kept[j]) {
            j += 1;
        }
        let put = |s: &Side<'a>| -> Vec<&'a str> { s.put[i..=j].concat() };
        let (x, y) = (put(&a), put(&b));
        let same_stretch = x == y;
        let both_rewrote = (i..j).any(|k| !a.kept[k] && !b.kept[k]);
        // A stretch can contain adjacent, independent replacements: each
        // side kept the lines the other replaced, but neither kept all of
        // them. Its replacements are anchored before its next kept base
        // line. Preserve that order instead of putting this side's whole
        // stretch before the other side's (or losing equal replacement
        // text at different anchors). A true overlap, a single side's
        // replacement, or a join without a known base uses the old policy.
        if known_base
            && !both_rewrote
            && !x.is_empty()
            && !y.is_empty()
            && a.kept[i..j].contains(&false)
            && b.kept[i..j].contains(&false)
            // If the whole stretches agree but divide that text
            // differently at a shared anchor, do not infer distinct
            // replacement lines from that ambiguous alignment.
            && (!same_stretch
                || (i..=j).all(|k| a.put[k].is_empty() || b.put[k].is_empty() || a.put[k] == b.put[k]))
        {
            for k in i..=j {
                let (mine, theirs) = (&a.put[k], &b.put[k]);
                out.extend_from_slice(mine);
                if !same_stretch || mine != theirs {
                    // Keep the existing duplicate step/rule rule and this
                    // side first for insertions at the same anchor. Equal
                    // stretches still collapse equal text at one anchor,
                    // not equal replacements at distinct anchors.
                    out.extend(theirs.iter().filter(|l| !(l.starts_with("- ") && x.contains(l))));
                }
            }
        } else {
            // a line one side changed and the other took out: the change stays
            out.extend_from_slice(&x);
            if !same_stretch {
                // the same step or rule added on both sides is there once
                out.extend(y.iter().filter(|l| !(l.starts_with("- ") && x.contains(l))));
            }
        }
        clash |= both_rewrote && !x.is_empty() && !y.is_empty() && !same_stretch;
        if j < base.len() {
            out.push(base[j]);
        }
        i = j + 1;
    }
    (out, clash)
}

// ---------- notes ----------

/// A note's parts: each heading of the second level with what is below it,
/// what comes before the first one under "". A heading that is there twice
/// is counted.
fn sections(body: &str) -> Vec<((String, usize), Vec<&str>)> {
    let mut out: Vec<((String, usize), Vec<&str>)> = vec![((String::new(), 0), Vec::new())];
    for (line, plain) in crate::note::marked(body) {
        if plain && line.starts_with("## ") {
            let name = line.trim_end().to_string();
            let n = out.iter().filter(|((h, _), _)| *h == name).count();
            out.push(((name, n), Vec::new()));
        } else if let Some(last) = out.last_mut() {
            last.1.push(line);
        }
    }
    for (_, lines) in &mut out {
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
    }
    out
}

/// The lines below a heading.
fn below<'s, 'a>(all: &'s [((String, usize), Vec<&'a str>)], key: &(String, usize)) -> Option<&'s [&'a str]> {
    all.iter().find(|(k, _)| k == key).map(|(_, l)| l.as_slice())
}

fn note(rel: &str, base: Option<&str>, here: &str, there: &str, out: &mut Joined) {
    let (hp, hb) = parts(here);
    let (tp, tb) = parts(there);
    let was = base.map(parts);
    let later = |key: &str| tp.text(key) > hp.text(key);
    let one_goal = rel.rsplit('/').next() == Some(crate::project::plan::FILE);
    let goal_is_theirs = later("goal_set");
    let mut merged = hp.clone();
    let keys: Vec<String> = hp.iter().chain(tp.iter()).map(|(k, _)| k.clone()).collect();
    let mut seen = HashSet::new();
    for key in keys.into_iter().filter(|k| seen.insert(k.clone())) {
        let (o, a, b) = (was.as_ref().and_then(|w| w.0.get(&key)), hp.get(&key), tp.get(&key));
        // unchanged there, or the same on both sides
        if a == b || (was.is_some() && b == o) {
            continue;
        }
        let value = match (a, b) {
            // changed only there; one that is gone there and changed here stays
            _ if was.is_some() && a == o => b.cloned(),
            (Some(x), Some(y)) => {
                let (value, lost) = one_value(&key, o, x, y);
                out.lost |= lost;
                Some(value)
            }
            (x, y) => x.or(y).cloned(),
        };
        match value {
            Some(v) => merged.set(&key, v),
            None => merged.remove(&key),
        }
    }
    out.text = merged.render();
    let (h, t) = (sections(hb), sections(tb));
    let o = was.as_ref().map(|w| sections(w.1));
    // this side's order; a section only they have, behind the one it follows there
    let mut order: Vec<&(String, usize)> = h.iter().map(|(k, _)| k).collect();
    for (i, (key, _)) in t.iter().enumerate() {
        if below(&h, key).is_none() {
            let after = t[..i].iter().rev().find_map(|(k, _)| order.iter().position(|x| *x == k));
            order.insert(after.map_or(order.len(), |p| p + 1), key);
        }
    }
    let mut parts: Vec<String> = Vec::new();
    for key in order {
        let (a, b, was) = (below(&h, key), below(&t, key), o.as_ref().and_then(|o| below(o, key)));
        let text: Option<Vec<&str>> = match (a, b) {
            // one goal: the one set later
            (Some(a), Some(b)) if one_goal && key.0 == "## Goal" && a != b && was != Some(a) && was != Some(b) => {
                Some(if goal_is_theirs { b } else { a }.to_vec())
            }
            (Some(a), Some(b)) => {
                // (a section both added: what both have is the base)
                let (all, clash) = lines(was.filter(|w| !w.is_empty()), a, b);
                out.clash |= clash;
                Some(all)
            }
            // only on one side: added there, or taken out on the other; one
            // that was changed meanwhile stays
            (Some(one), None) | (None, Some(one)) => (was != Some(one)).then(|| one.to_vec()),
            (None, None) => None,
        };
        let Some(text) = text else { continue };
        if key.0.is_empty() && text.iter().all(|l| l.trim().is_empty()) {
            continue;
        }
        let mut part = String::new();
        if !key.0.is_empty() {
            part.push_str(&key.0);
            part.push('\n');
        }
        part.push_str(&ended(&text));
        parts.push(part);
    }
    out.text.push_str(&parts.join("\n"));
}

/// Both sides gave a property another value: the one to keep, and whether
/// the other says something that is lost with it.
fn one_value(key: &str, was: Option<&Value>, here: &Value, there: &Value) -> (Value, bool) {
    if let (Value::List(a), Value::List(b)) = (here, there) {
        let old: &[String] = match was {
            Some(Value::List(o)) => o,
            _ => &[],
        };
        let mut out: Vec<String> = a.iter().filter(|x| b.contains(x) || !old.contains(x)).cloned().collect();
        for x in b {
            if !old.contains(x) && !out.contains(x) {
                out.push(x.clone());
            }
        }
        return (Value::List(out), false);
    }
    let (Value::Text(a), Value::Text(b)) = (here, there) else { return (here.clone(), true) };
    // the numbers of a count and the days of a date: the later one
    let number = |s: &str| s.parse::<f64>().ok();
    if let (Some(x), Some(y)) = (number(a), number(b)) {
        return (if y > x { there } else { here }.clone(), false);
    }
    let day = |s: &str| s.get(..10).is_some_and(|d| crate::output::parse_date(d).is_some());
    if day(a) && day(b) {
        return (if b > a { there } else { here }.clone(), false);
    }
    match key {
        // no longer in force on one side: not in force
        "status" => (if a == "active" { there } else { here }.clone(), false),
        "id" | "commit" => (here.clone(), false),
        _ => (here.clone(), true),
    }
}

// ---------- rules ----------

/// The rules a file holds: number and text.
fn rules(text: &str) -> BTreeMap<String, String> {
    text.lines().filter_map(crate::note::rule_line).map(|(id, t)| (id.to_string(), t.to_string())).collect()
}

/// A rule written here since the last sync whose number the other computer
/// gave to another rule meanwhile gets the next free one, with what is kept
/// about it.
fn room_for_rules(base: Option<&str>, here: &mut String, there: &str) -> Vec<(String, String)> {
    let out = rules_to_move(base, here, there);
    for (from, to) in &out {
        *here = renamed(here, from, to);
    }
    out
}

/// Those rules, each with its next number.
pub fn rules_to_move(base: Option<&str>, here: &str, there: &str) -> Vec<(String, String)> {
    let (old, mine, theirs) = (base.map(rules).unwrap_or_default(), rules(here), rules(there));
    let number = |id: &String| id.get(1..).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
    let mut last = old.keys().chain(mine.keys()).chain(theirs.keys()).map(number).max().unwrap_or(0);
    let mut out = Vec::new();
    for (id, text) in &mine {
        if !old.contains_key(id) && theirs.get(id).is_some_and(|t| t != text) {
            last += 1;
            out.push((id.clone(), format!("r{last}")));
        }
    }
    out
}

/// A text with an id exchanged for another where it stands as a word, also
/// in a property's name (`asked_r5`).
pub fn renamed(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(from) {
        let end = i + from.len();
        let before = rest[..i].chars().next_back().or(out.chars().next_back());
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric());
        let whole = !word(before) && !word(rest[end..].chars().next());
        out.push_str(&rest[..i]);
        out.push_str(if whole { to } else { from });
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

// ---------- env files ----------

fn env_key(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let line = line.strip_prefix("export ").unwrap_or(line);
    let (key, _) = line.split_once('=')?;
    let key = key.trim();
    (!key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then_some(key)
}

/// An env file by its keys: the changed value of each. One both changed is
/// this computer's, and `lost` says so.
fn env(base: Option<&str>, here: &str, there: &str) -> Joined {
    fn keys(text: &str) -> BTreeMap<&str, &str> {
        text.lines().filter_map(|l| Some((env_key(l)?, l))).collect()
    }
    let (old, mine, theirs) = (base.map(keys), keys(here), keys(there));
    let mut out = Joined::default();
    let mut lines: Vec<&str> = Vec::new();
    let mut done = BTreeSet::new();
    for line in here.lines() {
        let Some(key) = env_key(line) else {
            lines.push(line);
            continue;
        };
        if !done.insert(key) {
            continue; // the last one counts, and is written in the first's place
        }
        let mine = mine.get(key).copied();
        let was = old.as_ref().and_then(|o| o.get(key).copied());
        match theirs.get(key).copied() {
            // taken out there: gone, unless it was changed or added here
            None if old.is_some() && was == mine => {}
            None => lines.extend(mine),
            Some(t) if old.is_some() && was == mine => lines.push(t),
            Some(t) => {
                out.lost |= mine != Some(t) && !(old.is_some() && was == Some(t));
                lines.extend(mine);
            }
        }
    }
    for line in there.lines() {
        match env_key(line) {
            Some(key) if done.contains(key) => {}
            Some(key) => {
                done.insert(key);
                let (was, now) = (old.as_ref().and_then(|o| o.get(key).copied()), theirs.get(key).copied());
                // taken out here: gone, unless it was changed or added there
                if old.is_none() || was != now {
                    lines.extend(now);
                }
            }
            None if line.trim().is_empty() || here.lines().any(|l| l == line) => {}
            None if base.is_some_and(|b| b.lines().any(|l| l == line)) => {}
            None => lines.push(line),
        }
    }
    out.text = ended(&lines);
    out
}

#[cfg(test)]
mod ordered_join_tests {
    use super::*;

    fn both_ways(base: &[&str], a: &[&str], b: &[&str], expected: &[&str]) {
        assert_eq!(lines(Some(base), a, b), (expected.to_vec(), false));
        assert_eq!(lines(Some(base), b, a), (expected.to_vec(), false));
    }

    #[test]
    fn disjoint_replacements_follow_the_base_anchors() {
        both_ways(
            &["prepare", "verify", "remember"],
            &["prepare", "new verify", "remember"],
            &["new prepare", "verify", "remember"],
            &["new prepare", "new verify", "remember"],
        );
        both_ways(
            &["one", "two", "three", "four"],
            &["one", "new two", "three", "new four"],
            &["new one", "two", "new three", "four"],
            &["new one", "new two", "new three", "new four"],
        );
        both_ways(
            &["prepare", "verify", "remember"],
            &["ready", "verify", "remember"],
            &["prepare", "ready", "remember"],
            &["ready", "ready", "remember"],
        );
        both_ways(
            &["repeat", "old first", "repeat", "old second", "end"],
            &["repeat", "old first", "repeat", "new second", "end"],
            &["repeat", "new first", "repeat", "old second", "end"],
            &["repeat", "new first", "repeat", "new second", "end"],
        );
        both_ways(
            &["repeat", "repeat", "end"],
            &["first", "repeat", "end"],
            &["repeat", "second", "end"],
            &["first", "second", "end"],
        );
        both_ways(
            &["one", "two", "three", "four", "five", "end"],
            &["one", "draft", "review", "save", "five", "end"],
            &["new one", "two", "three", "four", "new five", "end"],
            &["new one", "draft", "review", "save", "new five", "end"],
        );
    }

    #[test]
    fn overlap_insert_delete_and_duplicate_policies_remain() {
        let base = ["base first", "base second", "end"];
        let a = ["A first", "base second", "end"];
        let b = ["B first", "base second", "end"];
        assert_eq!(lines(Some(&base), &a, &b), (vec!["A first", "B first", "base second", "end"], true));
        assert_eq!(lines(Some(&base), &b, &a), (vec!["B first", "A first", "base second", "end"], true));
        both_ways(
            &["keep", "remove", "end"],
            &["keep", "end"],
            &["keep", "remove", "addition", "end"],
            &["keep", "addition", "end"],
        );
        both_ways(
            &["keep", "remove", "end"],
            &["keep", "end"],
            &["keep", "revised", "end"],
            &["keep", "revised", "end"],
        );
        both_ways(
            &["keep", "end"],
            &["keep", "- common task", "end"],
            &["keep", "- common task", "end"],
            &["keep", "- common task", "end"],
        );
        assert_eq!(lines(None, &["a", "common"], &["b", "common"]), (vec!["a", "b", "common"], false));
        // Preserve ordinary local-first tie/duplicate policy at a shared
        // insertion anchor, while independent earlier replacements now
        // follow their original source order.
        let base = ["old A", "old B", "end"];
        let a = ["old A", "new B", "shared", "end"];
        let b = ["new A", "old B", "shared", "end"];
        assert_eq!(lines(Some(&base), &a, &b), (vec!["new A", "new B", "shared", "shared", "end"], false));
        // At the final shared anchor, the other side's replacement and
        // insertion are one group. Local-first intentionally need not be
        // commutative for such ambiguous insertions.
        assert_eq!(lines(Some(&base), &b, &a), (vec!["new A", "shared", "new B", "shared", "end"], false));
        // Equal full stretches split unequally at a shared anchor are
        // ambiguous; do not invent separate replacements there.
        both_ways(
            &["old A", "old B", "end"],
            &["old A", "ready", "shared", "end"],
            &["ready", "old B", "shared", "end"],
            &["ready", "shared", "end"],
        );
        both_ways(&["a", "b"], &[], &["a", "b"], &[]);
        both_ways(&["a", "b"], &["a", "b"], &["a", "b"], &["a", "b"]);
        // The previous policy coalesces the same list item, even when each
        // side adds it in its own replacement stretch.
        both_ways(
            &["old A", "old B", "end"],
            &["- same task", "old B", "end"],
            &["old A", "- same task", "end"],
            &["- same task", "end"],
        );
    }

    #[test]
    fn longer_alternating_and_equal_prefix_replacements_keep_every_position() {
        let originals: Vec<String> = (0..256).map(|i| format!("base-{i}")).collect();
        let base: Vec<&str> = originals.iter().map(String::as_str).collect();
        let a: Vec<&str> = base.iter().enumerate().map(|(i, old)| if i % 2 == 0 { "ready" } else { old }).collect();
        let mut b: Vec<&str> = base.iter().enumerate().map(|(i, old)| if i % 2 == 1 { "ready" } else { old }).collect();
        let mut expected = vec!["ready"; base.len()];
        both_ways(&base, &a, &b, &expected);
        // Very long common prefix between the two replacement stretches.
        *b.last_mut().unwrap() = "final";
        *expected.last_mut().unwrap() = "final";
        both_ways(&base, &a, &b, &expected);

        // A true overlap within a long stretch still takes the established
        // conflict path instead of assuming all neighboring changes agree.
        let mut c = b.clone();
        c[0] = "overlapping";
        assert!(lines(Some(&base), &a, &c).1);
        assert!(lines(Some(&base), &c, &a).1);
    }

    #[test]
    fn notes_keep_properties_sections_and_checklist_order() {
        let base = "---\nid: n7\ntitle: old\nstatus: active\n---\n## Run\n- [ ] First\n- [ ] Second\n";
        let a = "---\nid: n7\ntitle: new\nstatus: active\n---\n## Run\n- [ ] First\n- [x] Second\n";
        let b = "---\nid: n7\ntitle: old\nstatus: verified\n---\n## Run\n- [x] First\n- [ ] Second\n";
        for (a, b) in [(a, b), (b, a)] {
            let j = join("orchard/run.md", Some(base), a, b);
            let (props, body) = parts(&j.text);
            assert_eq!(props.text("id"), Some("n7"));
            assert_eq!(props.text("title"), Some("new"));
            assert_eq!(props.text("status"), Some("verified"));
            assert_eq!(body.trim(), "## Run\n- [x] First\n- [x] Second");
            assert!(!j.clash && !j.lost);
        }
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/sync/join.rs"]
mod tests;
