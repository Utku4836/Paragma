//! The sleep path: heavy work done after `pg finish`, in a short background
//! pg, so no command waits for it. It looks over the whole memory (which
//! notes may be outdated, what could be tidier) and keeps what it found in
//! state.db; the brief, `pg finish` and the kernel only read that.
//!
//! `PARAGMA_SLEEP=now` does it at once, in the same process (tests);
//! `PARAGMA_SLEEP=off` not at all.

use super::Context;
use crate::code::stale::Staleness;
use crate::index::Index;
use crate::kernel::tidy::{self, NoteFacts};
use crate::note::Kind;
use crate::output::now;
use crate::project::Project;
use crate::state::State;
use anyhow::Result;
use serde_json::json;

#[derive(clap::Args)]
pub struct Args {}

/// What the last sleep found.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub at: i64,
    /// (id, why) of the notes that may be outdated.
    pub outdated: Vec<(String, String)>,
    /// What could be tidier, each with its command.
    pub tidy: Vec<String>,
}

const KEY: &str = "sleep";

pub fn run(cx: &Context, _a: Args) -> Result<()> {
    let project = cx.need_project()?;
    // one at a time a project: another finish while this one works waits for the next
    let Some(_lock) = SleepLock::try_take(project)? else { return Ok(()) };
    let found = look(cx, project)?;
    State::open(project)?.set(
        KEY,
        &json!({
            "at": found.at,
            "outdated": found.outdated.iter().map(|(i, w)| json!([i, w])).collect::<Vec<_>>(),
            "tidy": found.tidy,
        })
        .to_string(),
    )
}

/// Looks over the whole memory now.
pub fn look(cx: &Context, project: &Project) -> Result<Found> {
    let index = Index::open(project)?;
    Ok(Found {
        at: now(),
        outdated: outdated(project, &index, Staleness::new(&cx.home, project))?,
        tidy: tidiness(project, &index)?,
    })
}

/// What the last sleep found (none yet: empty).
pub fn found(state: &State) -> Found {
    let Some(v) = state.get(KEY).and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()) else {
        return Found::default();
    };
    Found {
        at: v["at"].as_i64().unwrap_or(0),
        outdated: v["outdated"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_str()?.to_string())))
            .collect(),
        tidy: v["tidy"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect(),
    }
}

/// Starts the sleep after a finish: in the background, or as the
/// environment says.
pub fn start(cx: &Context, project: &Project) {
    match std::env::var("PARAGMA_SLEEP").as_deref() {
        Ok("off") => {}
        Ok("now") => {
            let _ = run(cx, Args {});
        }
        _ => {
            let Ok(exe) = std::env::current_exe() else { return };
            let mut c = std::process::Command::new(exe);
            c.args(["-p", &project.name, "sleep"])
                .current_dir(&cx.cwd)
                .env("PARAGMA_HOME", &cx.home.root)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            let _ = crate::sync::detach(&mut c);
        }
    }
}

/// The code a skill names in its text: `file#Symbol` (as pg read takes
/// it), each once.
pub fn code_named(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, '`' | '(' | ')' | '[' | ']' | ',' | ';' | '"')) {
        let word = word.trim_end_matches(['.', ':']);
        let Some((file, sym)) = word.split_once('#') else { continue };
        // a file with an extension and a symbol name: not a heading or a colour
        let named = !sym.is_empty() && sym.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':'));
        if !file.contains('.') || file.starts_with("http") || !named {
            continue;
        }
        let pair = (file.to_string(), sym.to_string());
        if !out.contains(&pair) {
            out.push(pair);
        }
    }
    out
}

/// The project's skills that name code no longer there, with why.
fn outdated_skills(stale: &mut Staleness<'_>, project: &Project) -> Result<Vec<(String, String)>> {
    let skills = crate::project::skills::list(project);
    if skills.is_empty() {
        return Ok(Vec::new());
    }
    let Some(code) = stale.code()? else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for s in skills {
        let text = crate::project::files::read_text(&project.dir.join(format!("{}.md", s.path))).unwrap_or_default();
        let mut gone = Vec::new();
        for (file, sym) in code_named(&text) {
            let there = match code.file(&file)? {
                Some((folder, path)) => {
                    code.symbols_of(&folder, &path)?.iter().any(|x| x.qualified == sym || x.name == sym)
                }
                // several files of that name: the one with the symbol
                None => {
                    let end = format!("/{file}");
                    code.named(&sym)?.iter().any(|x| x.path == file || x.path.ends_with(&end))
                }
            };
            if !there {
                gone.push(format!("{file}#{sym}"));
            }
        }
        if !gone.is_empty() {
            out.push((s.path.clone(), format!("{}{}", crate::kernel::code::SKILL_GONE, gone.join(", "))));
        }
    }
    Ok(out)
}

/// Every note that names its code and may be outdated, with why; and the
/// skills naming code that is gone.
pub(super) fn outdated(project: &Project, index: &Index, mut stale: Staleness<'_>) -> Result<Vec<(String, String)>> {
    let mut out = outdated_skills(&mut stale, project)?;
    for row in index.code_candidates()? {
        let props = index.props_at(&row.path);
        let names_code = props["code_state"].is_string()
            || (props["commit"].is_string() && (props["files"].is_array() || props["symbols"].is_array()));
        if !names_code || props["status"].as_str() == Some("superseded") {
            continue;
        }
        if let Some(d) = stale.drift(&props)?.filter(|d| !d.is_empty()) {
            let id = if row.id.is_empty() { row.path.trim_end_matches(".md").to_string() } else { row.id.clone() };
            out.push((id, d.text()));
        }
    }
    Ok(out)
}

/// A note as the tidying expert sees it: its pieces with their stored
/// vectors. A short note is one piece, but its `##` sections may still be
/// about different things: with enough of them each is read apart.
fn facts_of(project: &Project, index: &Index, id: &str, rel: &str) -> Option<NoteFacts> {
    let path = rel.trim_end_matches(".md").to_string();
    let mut st = index
        .db
        .prepare_cached(
            "SELECT c.heading, v.vec FROM chunks c JOIN vectors v ON v.key = c.key WHERE c.path = ?1 AND c.asks_for IS NULL ORDER BY c.rowid",
        )
        .ok()?;
    let mut pieces: Vec<(String, Vec<f32>)> = st
        .query_map([rel], |r| Ok((r.get(0)?, crate::embed::from_bytes(&r.get::<_, Vec<u8>>(1)?))))
        .ok()?
        .collect::<rusqlite::Result<_>>()
        .ok()?;
    if pieces.len() < tidy::PARTS {
        let sections = sections_of(&crate::project::files::read_text(&project.dir.join(rel)).ok()?);
        if sections.iter().filter(|s| !s.0.is_empty()).count() >= tidy::PARTS {
            let (headings, texts): (Vec<String>, Vec<String>) = sections.into_iter().unzip();
            pieces = headings.into_iter().zip(crate::embed::store::vectors(&index.db, &texts).ok()?).collect();
        }
    }
    Some(NoteFacts { id: if id.is_empty() { path.clone() } else { id.to_string() }, path, pieces })
}

/// A note's `##` sections, each with its text.
fn sections_of(text: &str) -> Vec<(String, String)> {
    let note = crate::note::Note::parse(text);
    let mut out: Vec<(String, String)> = Vec::new();
    let (mut heading, mut body) = (String::new(), String::new());
    let mut close = |heading: &str, body: &str| {
        if !body.trim().is_empty() {
            out.push((heading.to_string(), format!("{heading}. {body}")));
        }
    };
    for (line, plain) in crate::note::marked(&note.body) {
        if let Some(h) = line.strip_prefix("## ").filter(|_| plain) {
            close(&heading, &body);
            heading = h.trim().to_string();
            body.clear();
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    close(&heading, &body);
    out
}

/// What could be tidier in the notes (kernel/tidy.rs), as lines.
fn tidiness(project: &Project, index: &Index) -> Result<Vec<String>> {
    let mut notes: Vec<NoteFacts> = Vec::new();
    let mut st = index.db.prepare(
        "SELECT path, COALESCE(id, '') FROM notes WHERE kind = ?1 AND COALESCE(status, '') NOT IN ('archived', 'superseded') ORDER BY path",
    )?;
    let rows: Vec<(String, String)> =
        st.query_map([Kind::Note.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    for (path, id) in rows {
        notes.extend(facts_of(project, index, &id, &path));
    }
    if std::env::var_os("PG_EXPLAIN").is_some() {
        for n in &notes {
            if let Some(s) = tidy::spread(&n.pieces) {
                eprintln!("explain: {} parts alike {s:.3}", n.path);
            }
        }
    }
    Ok(tidy::tidy(&notes).iter().map(|t| t.text()).collect())
}

/// One sleep a project at a time.
struct SleepLock {
    _file: std::fs::File,
}

impl SleepLock {
    fn try_take(project: &Project) -> Result<Option<SleepLock>> {
        std::fs::create_dir_all(project.meta_dir())?;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(project.meta_dir().join("sleep.lock"))?;
        Ok(match f.try_lock() {
            Ok(()) => Some(SleepLock { _file: f }),
            Err(_) => None,
        })
    }
}
