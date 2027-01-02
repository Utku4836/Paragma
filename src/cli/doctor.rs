//! pg doctor: the state of a project's notes, its code and their indexes.

mod maintenance;
pub(super) use maintenance::configure_facts;

use super::Context;
use crate::index::Index;
use crate::output::count;
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {
    /// Inspect local hook timing and replay protection without opening source files
    #[arg(long, conflicts_with_all = ["rebuild", "experts", "usage", "maintenance"])]
    pub(super) hooks: bool,

    /// Rebuild the indexes from the note files and the code
    #[arg(long)]
    rebuild: bool,

    /// What each expert said, how often it was acted on and how it weighs now; what pg did by itself
    #[arg(long, conflicts_with = "rebuild")]
    experts: bool,

    /// Which commands were used on this computer, how often (the last 30 days; never sent anywhere)
    #[arg(long, conflicts_with_all = ["rebuild", "experts"])]
    usage: bool,

    /// Show a local review since the last checkpoint (first time: last 30 days)
    #[arg(long, conflicts_with_all = ["rebuild", "experts", "usage"])]
    maintenance: bool,

    /// With --maintenance: save this review's baseline, without changing notes
    #[arg(long, requires = "maintenance")]
    checkpoint: bool,

    /// Count structured facts in an explicitly chosen agent export (.jsonl or .md); local opt-in only
    #[arg(long, value_name = "FILE", requires = "maintenance")]
    facts_from: Vec<std::path::PathBuf>,
}

/// The commands used on this computer in the last 30 days, the most used
/// first; what `pg write` wrote, apart.
fn usage(cx: &Context) -> Result<()> {
    let counts = crate::state::usage::counts(&cx.home, 30);
    if counts.is_empty() {
        println!("no uses counted on this computer yet");
        return Ok(());
    }
    let mut by: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut writes: Vec<(String, usize)> = Vec::new();
    for (what, n) in &counts {
        let (cmd, kind) = what.split_once(' ').unwrap_or((what, ""));
        *by.entry(cmd.to_string()).or_insert(0) += n;
        if cmd == "write" && !kind.is_empty() {
            writes.push((kind.to_string(), *n));
        }
    }
    let mut list: Vec<(String, usize)> = by.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let all: usize = list.iter().map(|x| x.1).sum();
    println!("commands used on this computer, the last 30 days ({all} in all):");
    for (cmd, n) in &list {
        println!("  {cmd:<14} {n}");
    }
    if !writes.is_empty() {
        writes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let shown: Vec<String> = writes.iter().map(|(k, n)| format!("{k} {n}")).collect();
        println!("what pg write wrote: {}", shown.join(", "));
    }
    let used: Vec<&str> = list.iter().map(|x| x.0.as_str()).collect();
    let unused: Vec<&str> = ["open", "find", "read", "write", "run", "finish", "steps", "ls", "undo"]
        .into_iter()
        .filter(|c| !used.contains(c))
        .collect();
    if !unused.is_empty() {
        println!("not used: {}", unused.join(", "));
    }
    if let Some(project) = &cx.project {
        unread(project)?;
    }
    Ok(())
}

/// The project's skills and notes no conversation read in full in the last
/// 30 days (pg read, pg skill): worth a look, kept or not.
fn unread(project: &crate::project::Project) -> Result<()> {
    let state = crate::state::State::open(project)?;
    let read: std::collections::HashSet<String> =
        state.reads(crate::output::now() - 30 * 86_400)?.into_iter().map(|(r, _, _)| r).collect();
    let index = Index::open(project)?;
    // a note is read by its id, or by its path when it has none
    let read_it = |rel: &str| {
        let id = index.note_by_path(&format!("{rel}.md")).ok().flatten().map(|r| r.id).unwrap_or_default();
        read.contains(&format!("path:{rel}")) || (!id.is_empty() && read.contains(&id))
    };
    let skills: Vec<String> =
        crate::project::skills::list(project).into_iter().map(|s| s.path).filter(|p| !read_it(p)).collect();
    if !skills.is_empty() {
        let more = skills.len().saturating_sub(8);
        println!(
            "skills not read in 30 days ({}): {}{}",
            skills.len(),
            skills.iter().take(8).cloned().collect::<Vec<_>>().join(", "),
            if more > 0 { format!(" +{more}") } else { String::new() }
        );
    }
    let notes: Vec<String> = index
        .notes()?
        .into_iter()
        .filter(|n| n.kind == crate::note::Kind::Note && !crate::project::skills::is_skill(project, &n.path))
        .map(|n| if n.id.is_empty() { format!("path:{}", n.path.trim_end_matches(".md")) } else { n.id })
        .filter(|r| !read.contains(r))
        .collect();
    if !notes.is_empty() {
        println!("notes not read in 30 days: {} (pg ls lists them)", notes.len());
    }
    Ok(())
}

mod evidence;

/// What each expert said, how often the conversations acted on it and how
/// that weighs it now (kernel/adapt.rs), and what pg did by itself.
fn experts(cx: &Context, project: &crate::project::Project) -> Result<()> {
    let state = crate::state::State::open(project)?;
    let facts = super::perceive::facts(project, &state, false)?;
    let usage = crate::kernel::adapt::usage(&facts, &facts.said_log);
    let mut said: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for s in &facts.said_log {
        *said.entry(crate::kernel::adapt::kind(&s.key).to_string()).or_default() += 1;
    }
    println!("the three experts of {} (what they said, the last 8 weeks):", project.name);
    let about = |k: &str| match k {
        "ripple" => "callers a change left as they were",
        "outdated" => "notes whose code is gone or changed",
        "recipes" => "how the project runs (its test and build commands)",
        "known" => "a known fix for a failing run",
        "repeat" => "an error that keeps coming back",
        "cut" => "a conversation that stopped without a handoff",
        "so-far" => "this conversation's own work, after compaction",
        "work" => "who else is at work here",
        "told" => "notes from other conversations",
        "question" => "questions waiting on the user",
        "stuck" => "steps left open through several handoffs",
        "thin-handoff" => "a handoff without what is next",
        "unplanned" => "work without a recorded plan",
        "due" => "a due date near or past",
        "keep" => "a document read again and again",
        "tidy" => "notes to tidy",
        "drafts" => "drafts waiting for a cause",
        "revive" => "an archived note read again",
        _ => "",
    };
    use crate::kernel::gate::{EXPERTS, Level, expert_of, undone_often};
    for expert in ["code", "errors", "conversations"] {
        let kinds: Vec<(&String, &usize)> = said.iter().filter(|(k, _)| expert_of(k) == expert).collect();
        println!("  {expert}:");
        if kinds.is_empty() {
            println!("    nothing said yet");
        }
        for (kind, n) in kinds {
            let learned = match usage.get(kind) {
                Some(&(s, acted)) if s >= crate::kernel::adapt::LEARN_AFTER => {
                    let rate = crate::kernel::adapt::beta(acted, s);
                    format!("acted on {acted} of {s}; weighs ×{:.2} now", 0.5 + rate)
                }
                Some(&(s, acted)) => {
                    format!("acted on {acted} of {s}; learns after {}", crate::kernel::adapt::LEARN_AFTER)
                }
                None => "said only (nothing to act on)".to_string(),
            };
            println!("    {kind:<12} {:<4} {learned}  {}", n, crate::output::one_line(about(kind), 50));
        }
    }
    let auto = super::undo::undoable(&state)?;
    let all_auto = state.journal_of("auto", crate::output::now() - 30 * 86_400)?;
    // The two reads can straddle the 30-day boundary.
    let undone = all_auto.len().saturating_sub(auto.len());
    let count_of = |what: &str| {
        all_auto
            .iter()
            .filter(|e| matches!(&e.did, crate::state::journal::Did::Auto { what: w, .. } if w == what))
            .count()
    };
    println!(
        "what pg did by itself (30 days): {} for conversations that stopped, {}, {}, {}, recipes kept {}; {} undone (pg undo --list)",
        count(count_of("handoff") as i64, "handoff"),
        count(count_of("draft") as i64, "draft record"),
        count(count_of("flaky") as i64, "flaky test record"),
        count(count_of("outcome") as i64, "fix outcome line"),
        count(count_of("recipe") as i64, "time"),
        undone
    );
    // the gate: what each expert may do now (kernel/gate.rs)
    let writing: Vec<&str> =
        EXPERTS.iter().filter(|(_, l)| *l == Level::Do).map(|(n, _)| *n).filter(|n| !undone_often(&facts, n)).collect();
    let held: Vec<&str> =
        EXPERTS.iter().filter(|(n, l)| *l == Level::Do && undone_often(&facts, n)).map(|(n, _)| *n).collect();
    let off: Vec<&str> = EXPERTS.iter().filter(|(_, l)| *l == Level::Off).map(|(n, _)| *n).collect();
    println!("write by themselves: {}", writing.join(", "));
    if !held.is_empty() {
        println!("only say for now (a third or more of what they wrote was undone): {}", held.join(", "));
    }
    if !off.is_empty() {
        println!("turned off: {}", off.join(", "));
    }
    if std::env::var_os("PG_EXPLAIN").is_some() {
        evidence::report(cx, project, &state, facts.now, &usage)?;
    }
    Ok(())
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    if a.hooks {
        return super::hook::diagnostics(cx.need_project()?);
    }
    if a.usage {
        return usage(cx);
    }
    let project = cx.need_project()?;
    if a.maintenance {
        return maintenance::run(cx, project, a.checkpoint, &a.facts_from);
    }
    if a.experts {
        return experts(cx, project);
    }
    let t = std::time::Instant::now();
    // damage deep inside a file shows only when that part is read: looked
    // for here, and such a file set aside to be made again
    let mut repaired = Vec::new();
    let libs = cx.home.root.join("libs").join("libs.db");
    let meta = project.meta_dir();
    for path in [meta.join("index.db"), meta.join("code.db"), meta.join("state.db"), libs] {
        if crate::db::damaged(&path) {
            crate::db::set_aside(&path)?;
            repaired.push(path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        }
    }
    let cleared = leftovers(&project.dir);
    let twice = {
        let _lock = crate::project::files::WriteLock::take(&project.meta_dir())?;
        crate::sync::ids::repair(&project.dir)?
    };
    let mut index = Index::open(project)?;
    if a.rebuild {
        index.rebuild(project)?;
        for f in ["code.db", "code.db-wal", "code.db-shm"] {
            let _ = crate::safe::remove(&project.meta_dir().join(f));
        }
    }
    let code = crate::code::notes::open(&cx.home, project)?;
    let notes = index.count("SELECT COUNT(*) FROM notes");
    let chunks = index.count("SELECT COUNT(*) FROM chunks");
    let without_id = index.count("SELECT COUNT(*) FROM notes WHERE (id IS NULL OR id = '') AND kind != 'rule'");
    println!(
        "ok {}: {}, {} indexed ({} ms)",
        project.name,
        count(notes, "note"),
        count(chunks, "piece"),
        t.elapsed().as_millis()
    );
    for line in twice {
        println!("repaired: {line}");
    }
    let waiting =
        crate::embed::store::waiting(&index.db) + code.as_ref().map_or(0, |c| crate::embed::store::waiting(&c.db));
    if waiting > 0 {
        println!(
            "meaning: {} still to read, in the background; found by their words until then",
            count(waiting, "text")
        );
    }
    if cleared > 0 {
        println!(
            "cleared: {} of writes stopped halfway (their process was killed)",
            count(cleared as i64, "temporary file")
        );
    }
    if !repaired.is_empty() {
        println!("repaired: {} damaged, set aside (.broken) and made again", repaired.join(", "));
    }
    match &code {
        Some(c) => {
            let (files, symbols) = c.counts();
            let folders: Vec<String> = c.folders.iter().map(|f| f.key.clone()).collect();
            println!("code: {}, {} in {}", count(files, "file"), count(symbols, "symbol"), folders.join(", "));
        }
        None => println!("code: no folder linked (pg open in the code's folder links it)"),
    }
    for line in keys_out_of_place(cx, project) {
        println!("{line}");
    }
    for line in crate::damage::lines(&cx.home, Some(project)) {
        println!("{line}");
    }
    for problem in crate::settings::Settings::load(&cx.home).problems {
        println!("config.toml, not read: {problem}");
    }
    // the whole memory looked over now (what the sleep after pg finish does)
    let found = super::sleep::look(cx, project)?;
    if !found.outdated.is_empty() {
        println!("may be outdated ({}; still right: pg write --confirm <id>):", found.outdated.len());
        for (id, why) in &found.outdated {
            println!("  {id}: {}", why.trim_start_matches("may be outdated since it was written: "));
        }
    }
    if !found.tidy.is_empty() {
        println!("could be tidier ({}):", found.tidy.len());
        for t in &found.tidy {
            println!("  {t}");
        }
    }
    if without_id > 0 {
        let verb = if without_id == 1 { "is" } else { "are" };
        println!("{} without an id (written outside pg) {verb} found by path", count(without_id, "note"));
    }
    if crate::advisor::chosen(&crate::settings::Settings::load(&cx.home)).is_some()
        && let Some(pace) = crate::advisor::pace(&cx.home)
    {
        println!("advisor: {pace}");
    }
    if let Some(provider) = crate::advisor::chosen(&crate::settings::Settings::load(&cx.home))
        && crate::advisor::without_a_key(&cx.home).contains(&project.name)
    {
        println!(
            "the advisor is on, but this project keeps no key for it: {} (one another project has: pg -p <project> write --secret <name> --to <this one>)",
            provider.give_a_key()
        );
    }
    for line in crate::record::secrets::in_notes_lines(project) {
        println!("{line}");
    }
    {
        let hooks = super::hook::seen_lines(&crate::state::State::open(project)?);
        for line in hooks.into_iter().chain(super::hook::failures(&cx.home)) {
            println!("{line}");
        }
    }
    // a link to a folder that is gone: the code map shows nothing of it
    let links = crate::state::links::Links::load(&cx.home);
    let gone: Vec<String> =
        links.folders_of(&project.name).into_iter().filter(|f| !std::path::Path::new(f).is_dir()).collect();
    if !gone.is_empty() {
        println!("linked folder gone: {} (pg link --remove --gone; the code now: pg link <folder>)", gone.join(", "));
    }
    // files that are not notes in the memory: they go to GitHub with it
    let (count_other, folders) = not_notes(&project.dir);
    if count_other > 0 {
        println!(
            "{} in the memory that are not notes (in {}): they go to GitHub with the notes; keep code and big files in a folder of their own and pg link it",
            count(count_other as i64, "file"),
            folders.join(", ")
        );
    }
    Ok(())
}

/// Files in a project's memory folder that are neither notes nor pg's own:
/// how many, and the top folders they are in.
fn not_notes(dir: &std::path::Path) -> (usize, Vec<String>) {
    let mut n = 0;
    let mut folders: Vec<String> = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((d, top)) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            // Follow neither links out of memory nor loops back into it.
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if !name.starts_with('.') {
                    stack.push((path, if top.is_empty() { format!("{name}/") } else { top.clone() }));
                }
                continue;
            }
            let ours = name.ends_with(".md") || name.ends_with(".env") || name.starts_with('.');
            if !ours {
                n += 1;
                let at = if top.is_empty() { "./".to_string() } else { top.clone() };
                if !folders.contains(&at) {
                    folders.push(at);
                }
            }
        }
    }
    folders.sort();
    folders.truncate(6);
    (n, folders)
}

/// Clears the leftovers of killed writers in every folder of the memory.
fn leftovers(dir: &std::path::Path) -> usize {
    let mut n = crate::project::files::clear_leftovers(dir);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if e.file_type().is_ok_and(|t| t.is_dir()) && name != ".pg" && name != ".git" {
            n += leftovers(&e.path());
        }
    }
    n
}

#[cfg(all(test, unix))]
#[test]
fn non_notes_do_not_traverse_links() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let memory = dir.path().join("memory");
    std::fs::create_dir(&memory)?;
    std::fs::write(memory.join("local.txt"), "here")?;
    std::fs::write(dir.path().join("outside.txt"), "not in memory")?;
    std::os::unix::fs::symlink(dir.path(), memory.join("up"))?;
    assert_eq!(not_notes(&memory), (1, vec!["./".to_string()]));
    Ok(())
}

/// Keys where they should not be: a value in the code, an env file git
/// takes in.
fn keys_out_of_place(cx: &Context, project: &crate::project::Project) -> Vec<String> {
    use crate::project::env;
    const SHOWN: usize = 5;
    let folders = cx.code_dirs(project);
    let keys = env::everywhere(project, &folders);
    let mut out = Vec::new();
    for folder in &folders {
        let found = super::hook::guard::in_code(&keys, folder);
        if !found.is_empty() {
            let more = found.len().saturating_sub(SHOWN);
            let tail = if more > 0 { format!(" (+{more})") } else { String::new() };
            out.push(format!(
                "key in the code: {}{tail}: read it from the environment there, and make a new key if this was shared",
                found.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    for (file, all) in env::in_code(&folders) {
        if crate::code::git::would_take(&file) {
            out.push(format!(
                "{} holds {} and git would take it in: add it to .gitignore",
                file.display(),
                count(all.len() as i64, "value")
            ));
        }
    }
    out
}
