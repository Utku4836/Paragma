//! pg find: one search for everything memory holds. A code name or a
//! file of the project's code also finds the code itself, first, with the
//! notes about it. What this conversation was shown in full lately comes as
//! one line: it is still in the agent's context.

use super::{Context, NOTHING_FOUND, fail};
use crate::code::lang::Lang;
use crate::code::notes::{CodeNotes, marks};
use crate::index::Index;
use crate::output::{Budget, count, one_line};
use crate::project::Project;
use crate::search::{self, Hit, QueryKind, RecordStatus};
use crate::state::State;
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {
    /// Search managed file metadata in the active project
    #[arg(long, conflicts_with_all = ["user","all","contains","in_project","why","mcp_result"])]
    files: bool,
    /// Search personal memory (about the user, in every project) instead of a project; without a query all of it
    #[arg(long, conflicts_with_all = ["in_project", "all", "contains", "mcp_result", "why"])]
    pub(super) user: bool,
    /// What to look for: a topic, a question, an error line, a file or a code name
    #[arg(required_unless_present = "user", value_parser = super::text_value)]
    query: Vec<String>,

    /// Search another project
    #[arg(long = "in", value_name = "PROJECT")]
    in_project: Option<String>,

    /// Search every project
    #[arg(long)]
    all: bool,

    /// Also list code symbols containing this literal fragment (one project)
    #[arg(long, conflicts_with = "all")]
    contains: bool,

    /// Where the topic stands now, on one page: what is decided, the rules, what is open, known errors, notes
    #[arg(long, conflicts_with_all = ["all", "contains", "mcp_result", "why", "user"])]
    summary: bool,

    /// Explain displayed sources, match signals and possible decision conflicts.
    #[arg(long)]
    why: bool,

    /// Send the MCP adapter the displayed records alongside the CLI answer.
    #[arg(long, hide = true)]
    mcp_result: bool,
}

/// Results below this share of the best score are not shown.
const KEEP_RATIO: f64 = 0.3;
/// Results shown as one line after the budget for full text is spent.
const ONE_LINERS: usize = 5;
/// A result shown in full to the conversation this recently is not shown
/// in full again.
const STILL_IN_CONTEXT: i64 = 90 * 60;
const ABOUT_THE_USER: &str = "from personal memory, about the user:";

impl Args {
    pub(super) fn owner_file_operation(&self) -> bool {
        self.files
    }
    pub(super) fn run_user(self, home: &crate::project::Home, budget: usize) -> Result<()> {
        super::personal::scoped_find(home, budget, self.query.join(" "))
    }
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    let query = a.query.join(" ");
    if a.files {
        return crate::project::assets::show(cx.need_project()?, Some(&query), cx.budget);
    }
    let mut projects: Vec<Project> = match (&a.in_project, a.all, &cx.project) {
        (Some(name), _, _) => {
            vec![cx.home.project(name).ok_or_else(|| fail(super::NOT_FOUND, format!("no project {name:?}")))?]
        }
        (None, false, Some(p)) => vec![p.clone()],
        _ => cx.home.projects(),
    };
    if projects.is_empty() {
        return Err(fail(NOTHING_FOUND, format!("no results for {query:?}")));
    }
    let several = projects.len() > 1;
    // the project's own notes, and beside them those it hears over a bridge
    let home = (!several).then(|| projects[0].name.clone());
    if a.in_project.is_none()
        && let (Some(_), Some(p)) = (&home, &cx.project)
    {
        projects.extend(crate::project::bridges::heard(&cx.home, p));
    }
    let named = |project: &str, id: &str| match &home {
        Some(own) if own == project => id.to_string(),
        _ => format!("{project}:{id}"),
    };
    let mut hits: Vec<(String, Hit)> = Vec::new();
    // each project's state, opened once: outcomes now, what was shown below
    let states: Vec<Option<State>> = projects.iter().map(|p| State::open(p).ok()).collect();
    let indexes: Vec<(String, Index)> =
        projects.iter().map(|p| Ok((p.name.clone(), Index::open(p)?))).collect::<Result<_>>()?;
    for ((p, state), (_, index)) in projects.iter().zip(&states).zip(&indexes) {
        let mut found = search::find_with_evidence(index, &query)?;
        if let Some(state) = state {
            search::weigh_outcomes(&mut found, state);
            search::weigh_picks(&mut found, state, &query);
        }
        if home.as_ref().is_some_and(|own| *own != p.name) {
            // another project's goal and steps are not this one's
            found.retain(|h| h.kind != crate::note::Kind::Project);
            found.iter_mut().for_each(|h| h.score *= crate::project::bridges::WEIGHT);
        }
        hits.extend(found.into_iter().map(|h| (p.name.clone(), h)));
    }
    hits.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
    crate::output::mark("find: notes searched");
    let mut code = if several { Vec::new() } else { secret_lines(cx, &projects[0], &query) };
    if !several {
        code.extend(code_lines(cx, &projects[0], &query, a.contains)?);
        crate::output::mark("find: code lines");
        code.extend(doc_lines(cx, &projects[0], &query));
        crate::output::mark("find: doc lines");
        code.extend(lib_lines(cx, &projects[0], &query));
        crate::output::mark("find: libraries");
    }
    if hits.is_empty() && code.is_empty() {
        // nothing found: what the experts have still goes with the answer
        if !several && let Some(state) = &states[0] {
            for line in super::perceive::news(&projects[0], state).unwrap_or_default() {
                println!("{line}");
            }
        }
        let waiting: i64 = indexes.iter().map(|(_, i)| crate::embed::store::waiting(&i.db)).sum();
        let later = match waiting {
            0 => String::new(),
            n => format!(
                " by its words; {} not read for meaning yet (in the background, try again shortly)",
                count(n, "text")
            ),
        };
        let old = match super::archive::better(&projects[0], &query, std::iter::empty()) {
            Some(l) if !several => format!("; {l}"),
            _ => String::new(),
        };
        let own = super::personal::beside(&cx.home, &query);
        if !own.is_empty() {
            println!("{ABOUT_THE_USER}\n{}", own.join("\n"));
        }
        return Err(fail(NOTHING_FOUND, format!("no results for {query:?}{later}{old}")));
    }
    if a.summary && !several {
        let own = hits.into_iter().filter(|(p, _)| *p == projects[0].name).map(|(_, h)| h).collect();
        return super::summary::print(&projects[0], &query, own, cx.budget);
    }
    let top = hits.first().map(|h| h.1.score).unwrap_or(0.0);
    // what another record replaced: named in a line, not shown as if it held
    let mut replaced = Vec::new();
    hits.retain(|(p, h)| {
        if h.status != RecordStatus::Superseded {
            return true;
        }
        if h.score < top * KEEP_RATIO {
            return false;
        }
        let by = h.props.as_ref().and_then(|p| p["superseded_by"].as_str()).map(str::to_string).or_else(|| {
            h.text
                .rsplit("replaced by ")
                .next()
                .filter(|_| h.text.contains("replaced by "))
                .map(|r| r.trim_end_matches(')').trim().to_string())
        });
        replaced.push((p.clone(), h.id.clone(), by));
        false
    });
    // A relevant historical match cannot set the cutoff for current records.
    let best_current = hits.first().map(|h| h.1.score).unwrap_or(0.0);
    hits.retain(|h| h.1.score >= best_current * KEEP_RATIO);
    // IDs are local: another project's d2 cannot supersede this project's d1.
    let replaced = replacement_lines(replaced, &hits, &named);

    let scope = if several { "all projects".to_string() } else { format!("project {}", projects[0].name) };
    let mut b = Budget::new(cx.budget);
    b.add(&format!("ok {} ({scope})", count((hits.len() + code.len()) as i64, "result")));
    let mut records = Vec::new();
    for line in &code {
        if b.add(line) && a.mcp_result {
            records.push(serde_json::json!({"kind":"code","text":line}));
        }
    }
    // shown in full lately and not changed since: still in the agent's
    // context. A note edited or a record updated since is shown again.
    let mut seen = std::collections::HashSet::new();
    let mut versions = std::collections::HashMap::new();
    for ((p, state), (_, index)) in projects.iter().zip(&states).zip(&indexes) {
        let refs = hits.iter().filter(|(name, _)| *name == p.name).map(|(_, h)| h.id.as_str());
        let now = index.versions(refs).unwrap_or_default();
        let since = crate::output::now() - STILL_IN_CONTEXT;
        if let Some(saw) = state.as_ref().and_then(|s| s.seen_in_full(since).ok()) {
            for (id, v) in &now {
                if saw.get(id) == Some(v) {
                    seen.insert((p.name.clone(), id.clone()));
                }
            }
        }
        versions.insert(p.name.clone(), now);
    }
    let mut shown = 0;
    let mut in_full = Vec::new();
    let mut stale: Vec<(String, crate::code::stale::Staleness)> =
        projects.iter().map(|p| (p.name.clone(), crate::code::stale::Staleness::new(&cx.home, p))).collect();
    for (project, h) in &hits {
        let id = named(project, &h.id);
        let evidence = search::evidence::Evidence::from_hit(project, h);
        let from = evidence.origin.filter(|f| crate::record::outside(f)).map(|f| format!(" (from {f})"));
        let short = seen.contains(&(project.clone(), h.id.clone()));
        let block = if short {
            format!(
                "{id} {} {}{}: {} (shown above; pg read {id})",
                h.kind.as_str(),
                where_(h),
                from.clone().unwrap_or_default(),
                one_line(&h.text, 70)
            )
        } else {
            in_full.push((project.clone(), h.id.clone()));
            let warning = match (stale.iter_mut().find(|s| s.0 == *project), &h.props) {
                (Some((_, s)), Some(props)) => s.check(props)?,
                _ => None,
            };
            let block = match warning {
                Some(w) => full(&id, h).replacen('\n', &format!("\n({w})\n"), 1),
                None => full(&id, h),
            };
            // where its text came from, when outside the project
            match &from {
                Some(f) => block.replacen('\n', &format!("{f}\n"), 1),
                None => block,
            }
        };
        if b.add(&block) {
            if a.why {
                let _ = b.add(&evidence.line(&id));
            }
            if a.mcp_result {
                records.push(evidence.record(h));
            }
            shown += 1;
        } else {
            if !short {
                in_full.pop();
            }
            break;
        }
    }
    let rest = &hits[shown..];
    let mut snippets = Vec::new();
    for (project, h) in rest.iter().take(ONE_LINERS) {
        let id = named(project, &h.id);
        if b.add(&format!("{id} {} {}{}: {}", h.kind.as_str(), where_(h), similar(h), one_line(&h.text, 90))) {
            snippets.push((project, h));
            let evidence = search::evidence::Evidence::from_hit(project, h);
            if a.why {
                let _ = b.add(&evidence.line(&id));
            }
            if a.mcp_result {
                records.push(evidence.record(h));
            }
        }
    }
    if rest.len() > ONE_LINERS {
        b.add(&format!("+{} more: pg find \"{query}\" --budget {}", rest.len() - ONE_LINERS, cx.budget * 2));
    }
    // what was shown: a record read right after it answered the question
    if !several && let Some(state) = &states[0] {
        let ids: Vec<&str> = hits[..shown]
            .iter()
            .map(|(p, h)| (p, h))
            .chain(snippets.iter().copied())
            .filter(|(p, _)| **p == projects[0].name)
            .map(|(_, h)| h.id.as_str())
            .collect();
        let _ = state.record(crate::state::journal::Did::Find {
            query: query.clone(),
            ids: ids.iter().map(|s| s.to_string()).collect(),
        });
    }
    // what the best result is connected to, beyond these results
    if !several && let Some((_, best)) = hits.first().filter(|(p, _)| *p == projects[0].name) {
        let listed: Vec<String> = hits.iter().map(|(_, h)| h.id.clone()).collect();
        let links = crate::search::graph::connected_by(&projects[0], &indexes[0].1, &best.id, 2, &listed, false)?;
        if let Some(l) = crate::search::graph::line(&links) {
            b.add(&l.replacen("connected:", &format!("{} is connected to:", best.id), 1));
        }
    }
    if !several && let Some(l) = super::archive::better(&projects[0], &query, hits.iter().map(|(_, h)| h.text.as_str()))
    {
        b.add(&l);
    }
    let own = super::personal::beside(&cx.home, &query);
    if !own.is_empty() {
        b.add(&format!("{ABOUT_THE_USER}\n{}", own.join("\n")));
    }
    if !replaced.is_empty() {
        b.add(&format!("replaced, not in force: {} (pg read <id> for its history)", replaced.join(", ")));
    }
    // A conflicting decision is a review prompt, never silently resolved by age.
    if a.why || a.mcp_result {
        let displayed = hits[..shown].iter().map(|(p, h)| (p, h)).chain(snippets.iter().copied());
        for (project, left, right) in search::evidence::possible_conflicts(displayed) {
            let (left, right) = (named(project, left), named(project, right));
            let _ =
                b.add(&format!("possible conflict: {left} and {right}: compare the sources before applying either"));
        }
    }
    // a note another conversation here left, once
    if !several && let Some(state) = &states[0] {
        for line in super::perceive::news(&projects[0], state).unwrap_or_default() {
            b.add(&line);
        }
    }
    if a.mcp_result {
        println!("{}", serde_json::json!({"text":b.out.trim_end(),"matches":records}));
    } else {
        print!("{}", b.out);
    }
    // what was shown, per project: what is still in the agent's context,
    // and what upkeep keeps as used (record/upkeep.rs)
    for (p, state) in projects.iter().zip(&states) {
        let version = |id: &String| versions.get(&p.name).and_then(|v| v.get(id)).copied().unwrap_or(0);
        let full: Vec<(String, i64)> =
            in_full.iter().filter(|(n, _)| *n == p.name).map(|(_, id)| (id.clone(), version(id))).collect();
        let lines: Vec<String> = hits[..shown]
            .iter()
            .map(|(name, h)| (name, h))
            .chain(snippets.iter().copied())
            .filter(|(name, h)| **name == p.name && !full.iter().any(|(id, _)| *id == h.id))
            .map(|(_, h)| h.id.clone())
            .collect();
        // a search that found something never fails over bookkeeping
        if let Some(state) = state {
            let _ = state.shown_in_full(&full);
            let _ = state.shown(&lines);
        }
    }
    Ok(())
}

fn replacement_lines(
    replaced: Vec<(String, String, Option<String>)>,
    hits: &[(String, Hit)],
    named: &impl Fn(&str, &str) -> String,
) -> Vec<String> {
    replaced
        .into_iter()
        .filter(|(p, _, by)| by.as_ref().is_none_or(|b| !hits.iter().any(|(project, h)| p == project && h.id == *b)))
        .map(|(p, id, by)| {
            let id = named(&p, &id);
            match by {
                Some(b) => format!("{id} (replaced by {})", named(&p, &b)),
                None => id,
            }
        })
        .collect()
}

/// Library items the query names (`tree_sitter Parser new`), at the
/// version the project uses: the first ones in full.
fn lib_lines(cx: &Context, project: &Project, query: &str) -> Vec<String> {
    let dirs = cx.code_dirs(project);
    let Ok(found) = crate::libs::find(&cx.home, &dirs, query, LIB_ITEMS) else { return Vec::new() };
    found.iter().enumerate().map(|(i, f)| crate::libs::show(f, i >= LIB_IN_FULL)).collect()
}

/// Library items listed, and how many of them in full.
const LIB_ITEMS: usize = 6;
const LIB_IN_FULL: usize = 2;

/// How close in meaning a section of the project's documents must be to
/// be listed.
const DOC_MIN: f32 = 0.38;
/// Sections listed.
const DOCS: usize = 3;
/// What a query word in a section's heading adds.
const DOC_BY_NAME: f32 = 0.15;
/// Sections this far below the best one are left out.
const DOC_MARGIN: f32 = 0.06;

/// The sections of the project's Markdown files (README, docs/) a query is
/// about, by meaning: where to read, not the text.
fn doc_lines(cx: &Context, project: &Project, query: &str) -> Vec<String> {
    if search::classify(query) == QueryKind::Code || query.split_whitespace().count() < 2 {
        return Vec::new();
    }
    let Ok(Some(code)) = crate::code::CodeIndex::open_as_is(&cx.home, project) else { return Vec::new() };
    docs_about(&code, query, DOCS)
        .into_iter()
        .map(|s| {
            format!(
                "[doc] {}#{} {}-{}{}",
                code.display(&s.folder, &s.path),
                s.qualified,
                s.start,
                s.end,
                if s.doc.is_empty() { String::new() } else { format!(": {}", one_line(&s.doc, 90)) }
            )
        })
        .collect()
}

/// The sections of the project's documents closest to a text: by meaning,
/// and a little for a word of it in the heading.
pub(super) fn docs_about(code: &crate::code::CodeIndex, query: &str, n: usize) -> Vec<crate::code::Sym> {
    let Ok(mut near) = code.nearest_docs(query, 30) else { return Vec::new() };
    // a word of the query in the heading counts too ("folders" for "Folders")
    let words: Vec<String> = search::words_of(query).into_iter().filter(|w| w.chars().count() >= 4).collect();
    for (s, sim) in near.iter_mut() {
        let heading: Vec<String> = search::words_of(&s.name);
        if words.iter().any(|w| {
            heading.iter().any(|h| h.starts_with(w.as_str()) || w.starts_with(h.as_str()) && h.chars().count() >= 4)
        }) {
            *sim += DOC_BY_NAME;
        }
    }
    near.sort_by(|a, b| b.1.total_cmp(&a.1));
    if std::env::var_os("PG_EXPLAIN").is_some() {
        for (s, sim) in near.iter().take(6) {
            eprintln!("explain: doc {}#{} {sim:.3}", s.path, s.qualified);
        }
    }
    let top = near.first().map(|n| n.1).unwrap_or(0.0);
    near.into_iter().filter(|(_, sim)| *sim >= DOC_MIN && *sim >= top - DOC_MARGIN).take(n).map(|(s, _)| s).collect()
}

/// The project's secrets a query asks for, by title; never their values.
fn secret_lines(cx: &Context, project: &Project, query: &str) -> Vec<String> {
    let secrets = crate::project::env::everywhere(project, &cx.code_dirs(project));
    crate::project::env::matching(&secrets, query)
        .iter()
        .take(10)
        .map(|s| format!("[secret] {}: use ${} in pg run", s.show(), s.name))
        .collect()
}

/// The project's code a query names: a file, file#Symbol, or a symbol
/// ("Refund", "Cart.Total"), each with the notes about it.
fn code_lines(cx: &Context, project: &Project, query: &str, contains: bool) -> Result<Vec<String>> {
    let q = query.trim();
    let single_name = !q.contains(' ')
        && q.chars().next().is_some_and(char::is_uppercase)
        && q.chars().all(|c| c.is_alphanumeric() || c == '.');
    let codey = search::classify(q) == QueryKind::Code || Lang::of(q).is_some() || single_name;
    if !contains && (!codey || q.split_whitespace().count() > 2) {
        return Ok(Vec::new());
    }
    let Some(code) = crate::code::notes::open(&cx.home, project)? else { return Ok(Vec::new()) };
    let notes = CodeNotes::load(&Index::open(project)?)?;
    let (file, symbol) = match q.split_once('#') {
        Some((f, s)) => (Some(f), Some(s)),
        None if q.contains('/') || Lang::of(q).is_some() => (Some(q), None),
        None => (None, Some(q)),
    };
    let mut symbols = Vec::new();
    if contains {
        symbols = code.containing_name(q)?;
    } else if let Some(f) = file {
        let Some((folder, path)) = code.file(f)? else { return Ok(Vec::new()) };
        match symbol {
            Some(s) => {
                symbols.extend(code.symbols_of(&folder, &path)?.into_iter().filter(|x| x.qualified == s || x.name == s))
            }
            None => {
                let n = code.symbols_of(&folder, &path)?.len();
                let mark = marks(&notes.about(&path, None));
                return Ok(vec![
                    format!("[code] {}: {}  {mark}", code.display(&folder, &path), count(n as i64, "symbol"))
                        .trim_end()
                        .to_string(),
                ]);
            }
        }
    } else if let Some(s) = symbol {
        symbols = code.named(s)?;
    }
    Ok(symbols
        .iter()
        .take(3)
        .map(|s| {
            let mark = marks(&notes.about(&s.path, Some(&s.qualified)));
            format!(
                "[code] {}#{} {} {}-{}: {}  {mark}",
                code.display(&s.folder, &s.path),
                s.qualified,
                s.kind,
                s.start,
                s.end,
                if s.doc.is_empty() { &s.signature } else { &s.doc }
            )
            .trim_end()
            .to_string()
        })
        .collect())
}

fn where_(h: &Hit) -> String {
    let path = h.path.trim_end_matches(".md");
    if h.heading.is_empty() { path.to_string() } else { format!("{path}#{}", h.heading) }
}

fn full(id: &str, h: &Hit) -> String {
    format!("[{id} {}] {}{}\n{}\n", h.kind.as_str(), where_(h), similar(h), h.text.trim())
}

/// "  (+3 similar)" when near duplicates were folded into the result.
fn similar(h: &Hit) -> String {
    if h.similar == 0 { String::new() } else { format!("  (+{} similar)", h.similar) }
}

#[cfg(test)]
mod replacement_tests {
    use super::*;

    #[test]
    fn another_projects_id_does_not_hide_a_superseded_decision() {
        let old = || vec![("api".into(), "d1".into(), Some("d2".into()))];
        let replacement = Hit {
            id: "d2".into(),
            path: "decisions/new.md".into(),
            kind: crate::note::Kind::Decision,
            heading: String::new(),
            text: String::new(),
            score: 1.0,
            signal: search::MatchSignal::default(),
            status: RecordStatus::Active,
            props: None,
            decision: None,
            vec: Vec::new(),
            similar: 0,
        };
        let mut hits = [("web".into(), replacement)];
        let everywhere = |p: &str, id: &str| format!("{p}:{id}");
        let here = |_: &str, id: &str| id.to_string();
        assert_eq!(replacement_lines(old(), &hits, &everywhere), ["api:d1 (replaced by api:d2)"]);
        assert_eq!(replacement_lines(old(), &[], &here), ["d1 (replaced by d2)"]);
        hits[0].0 = "api".into();
        assert!(replacement_lines(old(), &hits, &everywhere).is_empty());
    }
}
