//! Notes tied to code. A note names the code it is about in its properties:
//!
//! ```text
//! files: [payments/refund.go, pricing/]      a file, or every file below a folder
//! symbols: [Refund, Cart.Total]              a function, method or type
//! ```
//!
//! and a rule in its text: "- r3: Refunds only within 30 days. (applies:
//! payments/)". A rule, a decision or an error without these is about the
//! files its text names by their path. When a symbol is renamed or moved, the notes naming it
//! follow.

use super::{CodeIndex, Rename};
use crate::index::{Index, update_note};
use crate::note::{Kind, Value};
use crate::project::{Home, Project};
use anyhow::Result;
use std::collections::{HashMap, HashSet};

/// A note (or rule) about some code.
#[derive(Clone, Debug, PartialEq)]
pub struct Linked {
    pub id: String,
    pub kind: Kind,
    /// Its first line or rule text.
    pub text: String,
}

/// The project's code index, with notes following renamed symbols.
pub fn open(home: &Home, project: &Project) -> Result<Option<CodeIndex>> {
    let Some((code, renames)) = CodeIndex::open(home, project)? else { return Ok(None) };
    if !renames.is_empty() {
        follow(project, &renames)?;
    }
    Ok(Some(code))
}

/// Every note and rule that names code, read once.
pub struct CodeNotes {
    entries: Vec<Entry>,
}

struct Entry {
    note: Linked,
    files: Vec<String>,
    symbols: Vec<String>,
}

impl CodeNotes {
    /// The code a record is about is in its properties. A rule, a decision or
    /// an error without them is about the files its own text names.
    pub fn load(index: &Index) -> Result<CodeNotes> {
        let mut entries: Vec<Entry> = Vec::new();
        let mut titles = HashMap::new();
        for kind in [Kind::Rule, Kind::Decision, Kind::Error, Kind::Note] {
            for n in index.notes_of(kind)? {
                // one that was replaced says what no longer holds
                if n.props["status"].as_str() == Some("superseded") {
                    continue;
                }
                let list = |key: &str| -> Vec<String> {
                    n.props[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                };
                let (files, symbols) = (list("files"), list("symbols"));
                let text = n.props["title"].as_str().unwrap_or("").to_string();
                if files.is_empty() && symbols.is_empty() {
                    titles.insert(n.id, text);
                } else {
                    entries.push(Entry { note: Linked { id: n.id, kind, text }, files, symbols });
                }
            }
        }
        let tied: HashSet<String> = entries.iter().map(|e| e.note.id.clone()).collect();
        let mut at: HashMap<String, usize> = HashMap::new();
        for kind in [Kind::Rule, Kind::Decision, Kind::Error] {
            for p in index.pieces_of(kind)? {
                let (files, symbols) = match applies(&p.text) {
                    Some(files) if kind == Kind::Rule => (files, Vec::new()),
                    _ if tied.contains(&p.id) => continue,
                    _ => named_in(&p.text),
                };
                if files.is_empty() {
                    continue;
                }
                // a record in several pieces is one record
                let i = *at.entry(p.id.clone()).or_insert_with(|| {
                    let text = titles.remove(&p.id).unwrap_or(p.text);
                    entries.push(Entry {
                        note: Linked { id: p.id, kind, text },
                        files: Vec::new(),
                        symbols: Vec::new(),
                    });
                    entries.len() - 1
                });
                entries[i].files.extend(files);
                entries[i].symbols.extend(symbols);
            }
        }
        Ok(CodeNotes { entries })
    }

    /// Whether no note names a file or a symbol.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Notes and rules an edit of a file touches: the ones about the file,
    /// and the ones only about a symbol it names (`text`: what the edit
    /// takes out and puts in).
    pub fn touched(&self, path: &str, text: &str) -> Vec<&Linked> {
        self.entries
            .iter()
            .filter(|Entry { files, symbols, .. }| {
                let here = files.iter().any(|f| covers(f, path));
                let named = symbols
                    .iter()
                    .any(|s| s.split_once('#').is_none_or(|(f, _)| covers(f, path)) && stands_in(s, text));
                here || (named && files.is_empty())
            })
            .map(|e| &e.note)
            .collect()
    }

    /// Notes and rules about a file, or about a symbol in it.
    pub fn about(&self, path: &str, symbol: Option<&str>) -> Vec<&Linked> {
        self.entries
            .iter()
            .filter(|Entry { files, symbols, .. }| {
                files.iter().any(|f| covers(f, path))
                    || symbol.is_some_and(|s| symbols.iter().any(|x| names(x, path, s)))
            })
            .map(|e| &e.note)
            .collect()
    }
}

/// Whether a symbol a note names stands in `text`, as a word of its own.
fn stands_in(entry: &str, text: &str) -> bool {
    let name = entry.rsplit(['#', '.']).next().unwrap_or(entry);
    !name.is_empty() && text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == name)
}

/// "[2 rules: r1, r3; 1 error: e45]" for notes about some code (ids while
/// they are few); "" for none.
pub fn marks(linked: &[&Linked]) -> String {
    if linked.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    for kind in [Kind::Rule, Kind::Decision, Kind::Error, Kind::Note] {
        let ids: Vec<&str> = linked.iter().filter(|l| l.kind == kind).map(|l| l.id.as_str()).collect();
        if ids.is_empty() {
            continue;
        }
        let n = crate::output::count(ids.len() as i64, kind.as_str());
        parts.push(if ids.len() <= 3 { format!("{n}: {}", ids.join(", ")) } else { n });
    }
    format!("[{}]", parts.join("; "))
}

/// "pricing/" covers every file below it; "refund.go" any file ending so.
fn covers(given: &str, path: &str) -> bool {
    let g = given.trim().trim_start_matches("./");
    if g.is_empty() {
        return false;
    }
    if g.ends_with('/') {
        return path.starts_with(g) || path.contains(&format!("/{g}"));
    }
    path == g || path.ends_with(&format!("/{g}"))
}

/// A `symbols` entry naming a symbol: "Refund", "Cart.Total" or
/// "payments/refund.go#Refund".
fn names(entry: &str, path: &str, symbol: &str) -> bool {
    match entry.split_once('#') {
        Some((f, s)) => covers(f, path) && (s == symbol || symbol.ends_with(&format!(".{s}"))),
        None => entry == symbol || symbol.ends_with(&format!(".{entry}")),
    }
}

/// The files a text names by their path (`src/pay.rs`, src/pay.rs#refund,
/// src/pay.rs:12), and the symbols it names in them. A bare file name is not
/// enough: many folders have a mod.rs.
fn named_in(text: &str) -> (Vec<String>, Vec<String>) {
    let (mut files, mut symbols) = (Vec::new(), Vec::new());
    for word in text.split(|c: char| c.is_whitespace() || "`'\"()[]<>,;|*".contains(c)) {
        let word = word.trim_matches(|c: char| ".:!?".contains(c)).replace('\\', "/");
        if word.contains("://") {
            continue;
        }
        let (path, symbol) = word.split_once('#').map_or((word.as_str(), None), |(p, s)| (p, Some(s)));
        let path = path.split(':').next().unwrap_or(path).trim_start_matches("./");
        let Some((folder, name)) = path.rsplit_once('/') else { continue };
        let is_file = name.rsplit_once('.').is_some_and(|(stem, kind)| {
            !stem.is_empty() && !kind.is_empty() && kind.chars().all(|c| c.is_ascii_alphanumeric())
        });
        if folder.is_empty() || !is_file {
            continue;
        }
        files.push(path.to_string());
        let symbol = symbol.and_then(|s| s.split(':').next()).filter(|s| !s.is_empty());
        if let Some(s) = symbol {
            symbols.push(format!("{path}#{s}"));
        }
    }
    (files, symbols)
}

/// The paths of "(applies: a/, b.go)" at the end of a rule.
fn applies(text: &str) -> Option<Vec<String>> {
    let (_, rest) = text.rsplit_once("(applies:")?;
    let inside = rest.split(')').next()?;
    // "payments\" as Windows writes it is payments/; "./payments/" is payments/
    Some(
        inside
            .split(',')
            .map(|s| s.trim().replace('\\', "/").trim_start_matches("./").to_string())
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

/// Rewrites the `symbols` and `files` of the notes that name a renamed or
/// moved symbol.
fn follow(project: &Project, renames: &[Rename]) -> Result<()> {
    let index = Index::open(project)?;
    for kind in [Kind::Rule, Kind::Decision, Kind::Error, Kind::Note] {
        // what a record's own text names: from now on it is in its
        // properties, as the text stays the way it was written
        let mut named: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
        if matches!(kind, Kind::Decision | Kind::Error) {
            for p in index.pieces_of(kind)? {
                let (files, symbols) = named_in(&p.text);
                let all = named.entry(p.path).or_default();
                all.0.extend(files);
                all.1.extend(symbols);
            }
        }
        for n in index.notes_of(kind)? {
            let list = |key: &str| -> Vec<String> {
                n.props[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect()
            };
            let (mut files, mut symbols) = (list("files"), list("symbols"));
            if files.is_empty() && symbols.is_empty() {
                (files, symbols) = named.remove(&n.path).unwrap_or_default();
                files.dedup();
                symbols.dedup();
            }
            let hits: Vec<&Rename> =
                renames.iter().filter(|r| symbols.iter().any(|s| names(s, &r.old_path, &r.old))).collect();
            if hits.is_empty() {
                continue;
            }
            update_note(project, &n.path, |note, _, _| {
                for r in &hits {
                    for s in symbols.iter_mut() {
                        if names(s, &r.old_path, &r.old) {
                            *s = if s.contains('#') { format!("{}#{}", r.new_path, r.new) } else { r.new.clone() };
                        }
                    }
                    for f in files.iter_mut() {
                        if *f == r.old_path {
                            *f = r.new_path.clone();
                        }
                    }
                }
                note.props.set("symbols", Value::List(std::mem::take(&mut symbols)));
                if !files.is_empty() {
                    note.props.set("files", Value::List(std::mem::take(&mut files)));
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/code/notes.rs"]
mod tests;
