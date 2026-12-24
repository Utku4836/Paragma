//! pg setup --import: what an agent's instructions or memory file already
//! says and the project does not, one line each, for the agent to sort (a
//! rule, a decision, a note, or nothing for the project) and keep with pg
//! write. Paragma's own section is left out; nothing is changed.
//!
//! ```text
//! pg setup --import              CLAUDE.md, AGENTS.md and Claude Code's memory of this folder
//! pg setup --import notes.md     one file (or a folder of .md files)
//! pg setup --import -            a text pasted on stdin
//! ```

use super::{Context, USAGE, fail};
use crate::index::Index;
use crate::note::Kind;
use crate::output::{Budget, count, one_line};
use anyhow::Result;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

/// As near as this to a record, a line is in memory already.
const KNOWN: f32 = 0.8;

pub fn run(cx: &Context, from: &str) -> Result<()> {
    let project = cx.need_project()?;
    let sources = sources(cx, from)?;
    let (lines, _) = candidates(&sources);
    let index = Index::open(project)?;
    let mut new = Vec::new();
    for (source, line) in &lines {
        let mut known = false;
        for kind in [Kind::Rule, Kind::Decision, Kind::Note] {
            known |= crate::record::near(&index, kind, line, 1)?.first().is_some_and(|(_, near)| *near >= KNOWN);
        }
        if !known {
            new.push((*source, line));
        }
    }
    let names = sources.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(", ");
    if new.is_empty() {
        println!("nothing new in {names}: {} looked at", count(lines.len() as i64, "line"));
        return Ok(());
    }
    println!(
        "{} of {} in {names} not in memory yet. Sort them: leave out what is not about the project, show the user, \
         then keep each with pg write --rule \"...\", --decision \"...\" --why \"...\" or <folder>/<note> \"...\"",
        new.len(),
        count(lines.len() as i64, "line")
    );
    let mut b = Budget::new(cx.budget);
    let mut shown = 0;
    let mut from = "";
    for &(source, line) in &new {
        // A new source and its first item are indivisible. Keep the usual
        // per-line rounding, but never leave a heading without its item.
        let start = b.out.len();
        if source != from && !b.add(&format!("{source}:")) {
            break;
        }
        if !b.add(&format!("- {}", one_line(line, 300))) {
            b.out.truncate(start);
            break;
        }
        from = source;
        shown += 1;
    }
    print!("{}", b.out);
    if shown < new.len() {
        println!("+{} more: --budget {}", new.len() - shown, cx.budget * 2);
    }
    Ok(())
}

/// Keeps the order of the sources, each line once. Avoids comparing each
/// candidate against the entire batch when importing a large notebook.
fn candidates(sources: &[(String, String)]) -> (Vec<(&str, String)>, usize) {
    let mut lines = Vec::new();
    let mut duplicates = 0;
    let mut seen = HashSet::new();
    for (name, text) in sources {
        for line in items(text) {
            if seen.insert(line.clone()) {
                lines.push((name.as_str(), line));
            } else {
                duplicates += 1;
            }
        }
    }
    (lines, duplicates)
}

/// The texts to bring in: (where from, text).
fn sources(cx: &Context, from: &str) -> Result<Vec<(String, String)>> {
    if from == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(vec![("the pasted text".into(), s)]);
    }
    let mut files = Vec::new();
    if from.is_empty() {
        for (folder, name) in [("", "CLAUDE.md"), ("", "AGENTS.md"), (".claude", "CLAUDE.md")] {
            let p = cx.cwd.join(folder).join(name);
            if p.is_file() {
                files.push((folder, p));
            }
        }
        // Claude Code's own memory of this folder
        let enc: String =
            cx.cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let mem = std::env::home_dir().unwrap_or_default().join(".claude").join("projects").join(enc).join("memory");
        files.extend(md_files(&mem).into_iter().map(|p| ("agent memory", p)));
        if files.is_empty() {
            return Err(fail(
                USAGE,
                "no CLAUDE.md, AGENTS.md or agent memory here: give a file (pg setup --import <file>)",
            ));
        }
    } else {
        let p = PathBuf::from(from);
        if p.is_dir() {
            files.extend(md_files(&p).into_iter().map(|p| ("", p)));
        } else if p.is_file() {
            files.push(("", p));
        } else {
            return Err(fail(USAGE, format!("no file {from}")));
        }
    }
    let mut read = Vec::new();
    for (folder, path) in files {
        let Some(name) = path.file_name() else { continue };
        match std::fs::read_to_string(&path) {
            Ok(text) => read.push((folder, name.to_string_lossy().into_owned(), text)),
            Err(e) => eprintln!("import: skipped {}: {e}", name.to_string_lossy()),
        }
    }
    if read.is_empty() {
        return Err(fail(USAGE, "no readable sources: give a Markdown file or a folder of .md files"));
    }
    // Keep the short label for unique names. Only readable, auto-discovered
    // sources can collide across folders; never print the user's home path.
    let mut repeated = HashSet::new();
    if from.is_empty() {
        let mut seen = HashSet::new();
        for (_, name, _) in &read {
            if !seen.insert(name) {
                repeated.insert(name.clone());
            }
        }
    }
    Ok(read
        .into_iter()
        .map(|(folder, name, text)| {
            let label = if !folder.is_empty() && repeated.contains(&name) { format!("{folder}/{name}") } else { name };
            (label, text)
        })
        .collect())
}

fn md_files(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md") && p.file_name().is_some_and(|n| n != "MEMORY.md"))
        .collect();
    out.sort();
    out
}

/// The lines worth sorting: list items and sentences; no headings, code,
/// front matter, or Paragma's own section.
pub fn items(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fence = None;
    let mut comment = false;
    let mut front = false;
    let mut ours = false;
    for (i, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let l = raw.trim();
        if i == 0 && l == "---" {
            front = true;
            continue;
        }
        if front {
            if l == "---" {
                front = false;
            }
            continue;
        }
        if let Some((marker, n)) = fence {
            if l.len() >= n && l.trim_start_matches(marker).is_empty() {
                fence = None;
            }
            continue;
        }
        if comment || l.contains("<!--") {
            // Hidden instructions, multi-line comments too, are not listed. Ignore mixed text/comment lines conservatively.
            let mut rest = l;
            while let Some((_, tail)) = rest.split_once(if comment { "-->" } else { "<!--" }) {
                comment = !comment;
                rest = tail;
            }
            continue;
        }
        if let Some(marker @ ('`' | '~')) = l.chars().next() {
            let n = l.len() - l.trim_start_matches(marker).len();
            if n >= 3 {
                fence = Some((marker, n));
                continue;
            }
        }
        if l.starts_with('#') {
            ours = crate::skills::ours(l);
            continue;
        }
        if ours || crate::skills::ours(l) {
            continue;
        }
        let l = l.trim_start_matches(['-', '*', '+', '>']).trim();
        let l = l
            .split_once(". ")
            .filter(|(n, _)| n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty())
            .map_or(l, |(_, r)| r);
        if l.chars().count() >= 12 {
            out.push(l.to_string());
        }
    }
    out
}

#[cfg(test)]
mod import_coverage {
    use super::*;

    #[test]
    fn skip_hidden_text_and_code_even_with_bom_and_nested_fence() {
        let markdown = "\u{feff}---\ninternal: ignore this\n---\n<!-- hidden\nHidden instruction\n-->\n~~~~md\n~~~\nCode example only\n~~~~\n- Keep the visible rule";
        assert_eq!(items(markdown), ["Keep the visible rule"]);
    }

    #[test]
    fn stable_first_source_wins_across_documents() {
        let sources = [
            ("first.md".to_string(), "A short sentence.\nAnother sentence.".into()),
            ("next.md".to_string(), "A short sentence.\nA final sentence.".into()),
        ];
        let (found, repeated) = candidates(&sources);
        assert_eq!(repeated, 1);
        assert_eq!(
            found,
            [
                ("first.md", "A short sentence.".into()),
                ("first.md", "Another sentence.".into()),
                ("next.md", "A final sentence.".into())
            ]
        );
    }
}
