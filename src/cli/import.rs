//! pg setup --import: what an agent's instructions or memory file already
//! says, brought into the project: the decision model sorts each line (a
//! rule, a decision, a note, or nothing for the project), the user
//! confirms. Paragma's own section is left out; nothing in the file is
//! changed.
//!
//! ```text
//! pg setup --import              CLAUDE.md, AGENTS.md and Claude Code's memory of this folder
//! pg setup --import notes.md     one file (or a folder of .md files)
//! pg setup --import prompt       a prompt for ChatGPT or Claude on the web: what they know
//! pg setup --import -            their answer, pasted on stdin
//! pg setup --import --yes        take what the model is sure of without asking
//! ```

use super::{Context, USAGE, fail};
use crate::decide::{Tend, act, questions as q};
use crate::index::Index;
use crate::note::Kind;
use crate::output::one_line;
use anyhow::Result;
use serde_json::json;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};

/// Lines sorted in one request.
const BATCH: usize = 40;

const PROMPT: &str = "List everything you know or remember about my software projects and how I like to work on \
them: decisions I made, rules I follow, tools and setups I use, things I asked you to always or never do. One \
short line each, as a plain list, no headings, nothing else. Leave out anything personal that is not about my work.";

pub fn run(cx: &Context, from: &str, yes: bool) -> Result<()> {
    if from == "prompt" {
        println!("Paste this into ChatGPT or Claude on the web, then give its answer to: pg setup --import -\n");
        println!("{PROMPT}");
        return Ok(());
    }
    let project = cx.need_project()?;
    let Some(t) = Tend::new(&cx.home, project)? else {
        return Err(fail(
            USAGE,
            "the import is sorted by the autonomous mode: turn it on first (pg setup --autonomy on --allow writes, and its key: pg setup --autonomy-key -)",
        ));
    };
    if !t.may("sort", "writes") {
        return Err(fail(USAGE, "the import needs writes allowed: pg setup --allow writes"));
    }
    let sources = sources(cx, from)?;
    let mut lines: Vec<(String, String)> = Vec::new(); // (from, line)
    for (name, text) in &sources {
        for l in items(text) {
            if !lines.iter().any(|(_, x)| *x == l) {
                lines.push((name.clone(), l));
            }
        }
    }
    if lines.is_empty() {
        println!("nothing to bring in from {}", sources.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(", "));
        return Ok(());
    }
    println!(
        "{} line(s) from {}; sorting them...",
        lines.len(),
        sources.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(", ")
    );
    let index = Index::open(project)?;
    let mut plan: Vec<(String, f64, String)> = Vec::new(); // (kind, sure, line)
    for chunk in lines.chunks(BATCH) {
        let input =
            chunk.iter().enumerate().map(|(i, (_, l))| format!("[line {}] {l}", i + 1)).collect::<Vec<_>>().join("\n");
        let qs: Vec<_> = (1..=chunk.len())
            .map(|i| {
                let mut x = q::import_line(&format!("l{i}"));
                x.instructions = format!("About [line {i}] only: {}", x.instructions);
                x
            })
            .collect();
        let answers = t
            .ask(&input, &qs)
            .map_err(|_| fail(USAGE, "the model did not answer: try again later (pg setup --autonomy status)"))?;
        for (i, (_, l)) in chunk.iter().enumerate() {
            let (kind, sure) = answers
                .get(&format!("l{}", i + 1))
                .and_then(|a| a.choice().map(|(b, s)| (b.to_string(), s)))
                .unwrap_or(("none".into(), 0.0));
            if kind == "none" {
                continue;
            }
            // already in memory
            let k = match kind.as_str() {
                "rule" => Kind::Rule,
                "decision" => Kind::Decision,
                _ => Kind::Note,
            };
            let known = crate::record::near(&index, k, l, 1)?.into_iter().next().is_some_and(|(_, s)| s >= 0.8);
            if !known {
                plan.push((kind, sure, l.clone()));
            }
        }
    }
    if plan.is_empty() {
        println!("nothing new for the project: what these files say is in memory already, or is not about the project");
        return Ok(());
    }
    let sure: Vec<&(String, f64, String)> = plan.iter().filter(|p| p.1 >= t.settings.act).collect();
    println!("the model sorted {} line(s) ({} sure):", plan.len(), sure.len());
    for (n, (kind, s, l)) in plan.iter().enumerate() {
        println!("  {}. {kind:<8} {:>3.0}%  {}", n + 1, s * 100.0, one_line(l, 100));
    }
    let take: Vec<&(String, f64, String)> = if yes {
        sure
    } else if std::io::stdin().is_terminal() {
        print!("take them all? [y = all / s = only the sure ones / n = none] ");
        use std::io::Write;
        std::io::stdout().flush()?;
        let mut a = String::new();
        std::io::stdin().read_line(&mut a)?;
        match a.trim().to_lowercase().as_str() {
            "y" | "yes" | "e" | "evet" => plan.iter().collect(),
            "s" => sure,
            _ => Vec::new(),
        }
    } else {
        let again = if from.is_empty() {
            "pg setup --import --yes".to_string()
        } else {
            format!("pg setup --import {from} --yes")
        };
        println!("nothing taken yet: show this list to the user; with their yes: {again} (takes the sure ones)");
        return Ok(());
    };
    let mut done = 0;
    for (kind, _, l) in take {
        let action = match kind.as_str() {
            "rule" => json!({"op": "record_rule", "text": l}),
            "decision" => json!({"op": "record_decision", "text": l}),
            _ => json!({"op": "record_note", "rel": crate::decide::jobs::free_in(project, "imported", l), "text": l}),
        };
        match act::apply(project, &action) {
            Ok(_) => done += 1,
            Err(e) => println!("  skipped \"{}\": {e}", one_line(l, 60)),
        }
    }
    println!("ok {done} brought in (pg undo lists them, one by one)");
    Ok(())
}

/// The texts to bring in: (where from, text).
fn sources(cx: &Context, from: &str) -> Result<Vec<(String, String)>> {
    if from == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(vec![("the pasted text".into(), s)]);
    }
    let mut files: Vec<PathBuf> = Vec::new();
    if from.is_empty() {
        for name in ["CLAUDE.md", "AGENTS.md", ".claude/CLAUDE.md"] {
            let p = cx.cwd.join(name);
            if p.is_file() {
                files.push(p);
            }
        }
        // Claude Code's own memory of this folder
        let enc: String =
            cx.cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let mem = std::env::home_dir().unwrap_or_default().join(".claude").join("projects").join(enc).join("memory");
        files.extend(md_files(&mem));
        if files.is_empty() {
            return Err(fail(
                USAGE,
                "no CLAUDE.md, AGENTS.md or agent memory here: give a file (pg setup --import <file>)",
            ));
        }
    } else {
        let p = PathBuf::from(from);
        if p.is_dir() {
            files.extend(md_files(&p));
        } else if p.is_file() {
            files.push(p);
        } else {
            return Err(fail(USAGE, format!("no file {from}")));
        }
    }
    Ok(files
        .into_iter()
        .filter_map(|f| Some((f.file_name()?.to_string_lossy().into_owned(), std::fs::read_to_string(&f).ok()?)))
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
    let mut code = false;
    let mut front = false;
    let mut ours = false;
    for (i, raw) in text.lines().enumerate() {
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
        if l.starts_with("```") {
            code = !code;
            continue;
        }
        if code {
            continue;
        }
        if l.starts_with('#') {
            ours = crate::skills::ours(l);
            continue;
        }
        if ours || crate::skills::ours(l) || l.starts_with("<!--") {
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
