//! pg run: run the tests or a build and say what the result means.
//!
//! ```text
//! pg run -- go test ./...
//! ```
//!
//! Instead of the whole output: which tests fail, whether each failure is
//! new, was failing already or comes and goes, the lines that say what went
//! wrong with the function they point at, and the fix memory already has
//! for that error. Exits with the command's exit code.
//!
//! The project's secrets are given to the command: $NAME in the command line
//! becomes the value (on every system), every secret is in its environment,
//! and a value showing up in the output is shown as $NAME again.

use super::{Context, USAGE, fail};
use crate::code::notes;
use crate::code::{CodeIndex, git};
use crate::index::Index;
use crate::note::Note;
use crate::output::{Budget, count, now, one_line};
use crate::project::files;
use crate::record;
use crate::state::State;
use crate::state::journal::Did;
use crate::state::links::Links;
use crate::testrun::{self, Run, parse};
use anyhow::{Context as _, Result};
use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(clap::Args)]
pub struct Args {
    /// Stop the command (and what it started) after this many seconds
    #[arg(long, value_name = "SECONDS", default_value_t = 600)]
    timeout: u64,

    /// The result as JSON: the tool's own counts, the failing tests (new,
    /// already, flaky), fixed ones, error lines, this run's log file, and
    /// what pg says as lines
    #[arg(long)]
    json: bool,

    /// Require a fresh JUnit XML or SARIF 2.1 report written by the command
    /// below this folder. Use a Git-ignored path for checked handoffs.
    /// Fail the check on missing, invalid or failing reports.
    #[arg(long, value_name = "PATH")]
    report: Option<std::path::PathBuf>,

    /// Give the command these keys of the project though its line does not name them (NPM_API,DB_URL): for a
    /// program that reads them by itself. Remembered for this command
    #[arg(long, value_name = "NAMES", value_delimiter = ',')]
    keys: Vec<String>,

    /// Keep the numbers it prints ("12.3 ms", "frames: 60") under this name, in the note measurements/<name>, and
    /// say what changed since the last time. Only of a run that went well
    #[arg(long, value_name = "NAME")]
    measure: Option<String>,

    /// Report use of an opened project skill alongside the recorded check result
    #[arg(long, value_name = "PROJECT_SKILL")]
    used_skill: Option<String>,

    /// The command, after --: pg run -- go test ./...
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true, value_name = "COMMAND")]
    command: Vec<String>,
}

/// Output lines kept: the first ones and, mostly, the last ones (where test
/// tools put their summary).
const HEAD_LINES: usize = 2_000;
const TAIL_LINES: usize = 20_000;
/// The exit code of a command stopped at its timeout (as timeout(1) gives).
const TIMED_OUT: i32 = 124;

/// Earlier runs of a command compared with.
const HISTORY: usize = 10;
/// Error lines explained.
const EXPLAINED: usize = 3;
/// An output longer than this many lines is named, with where its errors are.
const WHOLE_OUTPUT: usize = 20;
/// Runs whose whole output is kept, each in its own file (`.pg/runs/`).
const RUN_LOGS: usize = 20;

/// This run's whole output, in a file of its own: a path said for an
/// earlier run still shows that run.
struct Log {
    path: Option<std::path::PathBuf>,
    written: bool,
}

impl Log {
    fn new(project: Option<&crate::project::Project>) -> Self {
        let path = project.map(|p| {
            let stamp = stamp();
            p.meta_dir().join("runs").join(format!("run-{stamp}-{}.log", std::process::id()))
        });
        Log { path, written: false }
    }

    /// Writes it (once), leaving the newest RUN_LOGS: its path.
    fn keep(&mut self, output: &str) -> Option<&std::path::Path> {
        let path = self.path.as_ref()?;
        if !self.written {
            let dir = path.parent()?;
            crate::safe::create_dir(dir).ok()?;
            let mut old: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("run-") && n.ends_with(".log"))
                })
                .collect();
            old.sort();
            while old.len() >= RUN_LOGS {
                let _ = crate::safe::remove(&old.remove(0));
            }
            crate::safe::write_plain(path, output).ok()?;
            self.written = true;
        }
        Some(path)
    }
}

/// "20261121-143005" (UTC), sortable as text.
fn stamp() -> String {
    let t = now();
    let s = t.rem_euclid(86_400);
    format!("{}-{:02}{:02}{:02}", crate::output::date(t).replace('-', ""), s / 3600, s % 3600 / 60, s % 60)
}

/// The keys a command gets: those its line names, those asked for with
/// --keys, now or before for the same command. Every other key stays where
/// it is.
fn given_keys(
    cx: &Context,
    command: &str,
    asked: &[String],
    all: &[crate::project::env::Secret],
) -> Result<Vec<crate::project::env::Secret>> {
    let Some(project) = &cx.project else { return Ok(Vec::new()) };
    let asked: Vec<String> = asked.iter().map(|k| k.trim().trim_start_matches('$').to_string()).collect();
    if let Some(unknown) = asked.iter().find(|k| !all.iter().any(|s| s.name == **k)) {
        let names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
        return Err(fail(USAGE, format!("no key {unknown} here (keys: {})", names.join(", "))));
    }
    let mut names = crate::project::env::named_in(command, all);
    if !all.is_empty() {
        let state = State::open(project)?;
        let place = format!("keys-for:{}", testrun::normalized(&crate::project::env::hide(command, all)));
        let before = state.get(&place).unwrap_or_default();
        names.extend(before.split(',').filter(|n| !n.is_empty()).map(str::to_string));
        if !asked.is_empty() {
            names.extend(asked);
            let mut keep: Vec<&str> = names.iter().map(String::as_str).collect();
            keep.sort_unstable();
            keep.dedup();
            state.set(&place, &keep.join(","))?;
        }
    }
    Ok(all.iter().filter(|s| names.contains(&s.name)).cloned().collect())
}

/// What to say of the keys a failed command did not get: the ones its
/// output speaks of, else that there are some.
fn keys_not_given(
    output: &str,
    given: &[crate::project::env::Secret],
    all: &[crate::project::env::Secret],
) -> Option<String> {
    let rest: Vec<&str> =
        all.iter().filter(|s| !given.iter().any(|g| g.name == s.name)).map(|s| s.name.as_str()).collect();
    let spoken: Vec<&str> = rest.iter().copied().filter(|n| output.contains(n)).collect();
    let names = if spoken.is_empty() { None } else { Some(spoken.join(",")) }?;
    Some(format!(
        "the command was not given {names}: it reads the key by itself. pg run --keys {names} -- <the same command> gives it, now and every later time"
    ))
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    let skill_check = a.used_skill.as_deref().map(|path| super::skill::ClaimedUse::begin(cx, path)).transpose()?;
    let command = join(&a.command);
    let pending = a.report.as_ref().map(|path| testrun::report::Pending::new(&cx.cwd, path)).transpose()?;
    let all = cx.project.as_ref().map(|p| crate::project::env::everywhere(p, &cx.code_dirs(p))).unwrap_or_default();
    let secrets = given_keys(cx, &command, &a.keys, &all)?;
    let line = crate::project::env::for_shell(&command, &secrets);
    crate::output::mark("run: secrets");
    let before = checkout_state(cx);
    let started = Instant::now();
    let (mut exit, output, timed_out) = execute(&line, &cx.cwd, &secrets, a.timeout)?;
    let seconds = started.elapsed().as_secs_f64();
    // A successful command says nothing about source first observed after
    // it ran. Neither absent nor changed snapshots qualify for a handoff.
    let after = checkout_state(cx);
    let tested = before.filter(|s| after.as_ref() == Some(s));
    let output = crate::project::env::hide(&output, &all);
    // as shown and kept in the history of runs: without any value typed in it
    let command = crate::project::env::hide(&command, &all);
    let mut parsed = parse::parse(&output);
    let mut report_note = None;
    if let Some(report) = pending {
        match report.read(&cx.cwd, &secrets) {
            Ok(mut result) if result.counts.is_some() => {
                if exit == 0 && !result.failed.is_empty() {
                    exit = 1;
                    report_note = Some("JUnit reported test failures although the command exited 0".to_string());
                }
                if exit != 0 && result.errors.is_empty() {
                    result.errors = parsed.errors;
                }
                parsed = result;
            }
            Ok(result) => {
                report_note = Some(if result.errors.is_empty() {
                    "SARIF: no active errors".to_string()
                } else {
                    if exit == 0 {
                        exit = 1;
                    }
                    parsed.errors = result.errors;
                    "SARIF: active errors".to_string()
                });
            }
            Err(e) => {
                if exit == 0 {
                    exit = 1;
                }
                // Do not infer fixed tests from partial stdout when the
                // requested source of test evidence could not be read.
                parsed = parse::Parsed::default();
                report_note = Some(format!("report check failed: {e}"));
            }
        }
    }
    // the numbers the test tool said itself; else the lines pg read
    let counts = parsed.counts;
    crate::output::mark("run: command done");
    // the command may have made or removed files
    crate::code::files::forget();
    if let Some(p) = &cx.project {
        crate::code::git::changed_ahead(cx.code_dirs(p), &cx.home);
    }
    let code = match &cx.project {
        Some(p) => notes::open(&cx.home, p)?,
        None => None,
    };
    let run = Run {
        at: now(),
        command: command.clone(),
        exit,
        seconds,
        failing: parsed.failed.clone(),
        passed: counts.as_ref().map(|c| c.passed).unwrap_or(parsed.passed),
        errors: parsed.errors.clone(),
        changed: code.as_ref().map(changed_files).unwrap_or_default(),
        symbols: code.as_ref().map(changed_symbols).unwrap_or_default(),
        // A shell pipeline may have swallowed the test runner's exit
        // status without naming the failed tests. It is not proof of a pass.
        code: if exit == 0 && counts.as_ref().is_some_and(|c| c.failed > 0) {
            String::new()
        } else {
            tested.map(|s| s.code).unwrap_or_default()
        },
    };
    crate::output::mark("run: code index and changes");

    let mut b = Budget::new(if a.json { usize::MAX / 4 } else { cx.budget });
    let mut log = Log::new(cx.project.as_ref());
    let tests = tests_said(counts.as_ref(), &run);
    if timed_out {
        b.add(&format!("fail {command}: stopped after {} s (--timeout), with what it started{tests}", a.timeout));
    } else if exit == 0 {
        b.add(&format!("ok {command} ({:.1} s){tests}", run.seconds));
    } else {
        b.add(&format!("fail {command} (exit {exit}, {:.1} s){tests}", run.seconds));
    }

    if let Some(note) = report_note {
        b.add(&note);
    }
    let Some(project) = &cx.project else {
        if a.report.is_some() {
            for line in run.errors.iter().take(EXPLAINED) {
                b.add(line);
            }
        }
        tail(&mut b, &output, if exit == 0 { 3 } else { 40 }, &mut log);
        b.add("(no project here: pg open keeps the history of runs and finds known fixes)");
        if a.json {
            print_json(&run, counts.as_ref(), &Default::default(), timed_out, None, &b);
            exit_with(exit);
        }
        finish(&b, exit);
    };
    if exit == 0 && run.passed > 0 && run.code.is_empty() && counts.as_ref().is_none_or(|c| c.failed == 0) {
        b.add("checkout changed during the command or could not be verified; rerun the tests before pg finish --check");
    }
    let state = State::open(project)?;
    let history = state.runs(Some(&command), HISTORY)?;
    let verdict = testrun::judge(&run, &history);
    if let Some((median, n)) = testrun::slower_than_usual(&run, &history) {
        b.add(&format!(
            "slower than usual: {:.1} s vs median {median:.1} s across {n} passing runs with the same test count",
            run.seconds
        ));
    }
    let list = |v: &[String]| v.join(", ");
    if !verdict.new.is_empty() {
        b.add(&format!("new: {}", list(&verdict.new)));
    }
    if !verdict.already.is_empty() {
        let v: Vec<String> = verdict.already.iter().map(|(t, n)| format!("{t} ({n} runs)")).collect();
        b.add(&format!("failing already: {}", v.join(", ")));
    }
    if !verdict.flaky.is_empty() {
        b.add(&format!("flaky (fails now and then): {}", list(&verdict.flaky)));
    }
    if !verdict.fixed.is_empty() {
        b.add(&format!("fixed since the last run: {}", list(&verdict.fixed)));
        state.tests_fixed(&command, &verdict.fixed)?;
    }

    let index = Index::open(project)?;
    let mut unexplained: Option<(String, Vec<String>)> = None;
    // the same errors as this conversation's last run of it: said already
    let previous = state.my_last_run()?.filter(|p| p.command == command && p.exit != 0);
    let signatures = |errors: &[String]| -> Vec<String> {
        let mut v: Vec<String> = errors.iter().map(|e| record::signature::normalize(e)).collect();
        v.sort();
        v
    };
    let said = state.said()?;
    let skill_hints: Vec<_> = if exit != 0 {
        run.errors.iter().take(EXPLAINED).map(|line| super::skill::for_error(&index, project, line)).collect()
    } else {
        Vec::new()
    };
    let new_skill_hint = skill_hints.iter().flatten().any(|hint| hint.is_new(&said));
    // ...unless memory has a fix for one of them not shown yet
    let news = run.errors.iter().take(EXPLAINED).any(|line| {
        known(&index, project, line)
            .ok()
            .flatten()
            .and_then(|k| known_id(&k).map(|id| !said.contains(&format!("known:{id}"))))
            .unwrap_or(false)
    });
    let same_as_before = exit != 0
        && !run.errors.is_empty()
        && !news
        && !new_skill_hint
        && previous.as_ref().is_some_and(|p| signatures(&p.errors) == signatures(&run.errors));
    let mut places: Vec<usize> = Vec::new();
    if same_as_before {
        b.add(&format!(
            "errors: the same {} as the last run here (first: {})",
            run.errors.len(),
            one_line(&run.errors[0], 100)
        ));
        if known(&index, project, &run.errors[0])?.is_none() {
            unexplained = Some((run.errors[0].clone(), Vec::new()));
        }
    } else if exit != 0 && !run.errors.is_empty() {
        b.add("errors:");
        // lines already said as part of an error above are not errors again
        let mut told: Vec<String> = Vec::new();
        for (line, skill_hint) in run.errors.iter().take(EXPLAINED).zip(skill_hints) {
            if told.iter().any(|t| t.trim() == line.trim()) {
                if let Some(hint) = skill_hint.filter(|h| h.is_new(&said)) {
                    hint.deliver(&state, &mut b)?;
                }
                continue;
            }
            b.add(line);
            // what explains it: the values compared, its own frames
            let (at, details) = testrun::explain::context(&output, line);
            places.extend(at);
            let mut files_hit = Vec::new();
            if let Some(code) = &code {
                for (file, n) in parse::locations(line) {
                    if let Some((folder, path)) = code.locate(&file)? {
                        files_hit.push(code.display(&folder, &path));
                        if let Some(s) = code.at(&folder, &path, n)? {
                            b.add(&format!(
                                "  in {}#{} ({} {}-{})",
                                code.display(&folder, &path),
                                s.qualified,
                                s.kind,
                                s.start,
                                s.end
                            ));
                        }
                    }
                }
            }
            for d in details {
                b.add(&format!("    {d}"));
                told.push(d);
            }
            let known = match known(&index, project, line)? {
                Some(k) => Some(k),
                None => known_elsewhere(cx, project, line)?,
            };
            match known {
                // its fix in full once a conversation; after that by its id
                Some(k) if known_id(&k).is_some_and(|id| said.contains(&format!("known:{id}"))) => {
                    b.add(&format!("  known: {} (its fix was shown above)", known_id(&k).unwrap_or("")));
                }
                Some(k) => {
                    b.add(&format!("  known: {k}"));
                    if let Some(id) = known_id(&k) {
                        state.fix_shown(id, &command, &run.failing)?;
                        state.say(&[format!("known:{id}")])?;
                    }
                }
                None if unexplained.is_none() => unexplained = Some((line.clone(), files_hit)),
                None => {}
            }
            if let Some(hint) = skill_hint {
                hint.deliver(&state, &mut b)?;
            }
        }
    }
    if exit != 0
        && let Some(line) = keys_not_given(&output, &secrets, &all)
    {
        b.add(&line);
    }
    if exit != 0 {
        // a name the build looked for in a library: what the library has
        for h in crate::libs::hints(&cx.home, &cx.code_dirs(project), &output).unwrap_or_default() {
            b.add(&format!("library: {h}"));
        }
    }
    // a change that left callers as they were; a build that fails names them itself
    if exit == 0
        && let Some(c) = &code
    {
        for w in super::ripple::warnings(project, c, None, false) {
            b.add(&format!("ripple: {w}"));
        }
    }
    // the whole output, for the part around an error (a short one was all said)
    // (the same errors as before: named with them already)
    if exit != 0
        && !run.errors.is_empty()
        && !same_as_before
        && output.lines().filter(|l| !l.trim().is_empty()).count() > WHOLE_OUTPUT
        && let Some(path) = log.keep(&output)
    {
        let lines = places.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ");
        let at = match places.len() {
            0 => String::new(),
            1 => format!("; the error at line {lines}"),
            _ => format!("; the errors at lines {lines}"),
        };
        b.add(&format!("(whole output: {}{at})", path.display()));
    }
    let tests_seen = run.passed > 0 || !run.failing.is_empty();
    if exit != 0 && run.errors.is_empty() {
        tail(&mut b, &output, 30, &mut log); // nothing understood: the output says it best
    } else if exit == 0 && !tests_seen {
        tail(&mut b, &output, 60, &mut log); // not a test run (an API call, a script): its output is the answer
    }
    let keep = |line: &str| format!("keep:{}", record::signature::normalize(line));
    let unexplained = unexplained.filter(|(line, _)| {
        !said.contains(&keep(line)) && worth_keeping(line, &state.runs(None, LOOK_BACK).unwrap_or_default())
    });
    if let Some((line, files)) = unexplained {
        state.say(&[keep(&line)])?;
        let files = if files.is_empty() { String::new() } else { format!(" --files {}", files.join(",")) };
        b.add(&format!(
            "once fixed, remember it: pg write --error {:?} --cause \"...\" --fix \"...\"{files}",
            one_line(&line, 120)
        ));
    } else if !verdict.fixed.is_empty()
        && let Some(line) =
            history.first().and_then(|r| r.errors.iter().find(|l| record::says_something(l)).or(r.errors.first()))
        && known(&index, project, line)?.is_none()
    {
        // a draft: the error, and the change that fixed it; the agent says why.
        // The change is what changed after the failing run (kernel), when
        // that run kept its functions; else all changed since the commit
        let failed = history.first();
        let narrowed = failed.and_then(|f| {
            let kept = !f.symbols.is_empty() || f.changed.is_empty();
            crate::kernel::errors::fix_changes(kept.then_some(f.symbols.as_slice()), &run.symbols)
        });
        let changes: Vec<(String, String)> = match (&code, narrowed) {
            (Some(_), Some(names)) => names
                .into_iter()
                .map(|n| {
                    let file = n.split_once('#').map(|(f, _)| f.to_string()).unwrap_or_else(|| n.clone());
                    (n, file)
                })
                .collect(),
            // the functions it changed (a new file may be anything)
            (Some(c), None) => crate::code::work::changed(c)
                .unwrap_or_default()
                .into_iter()
                .filter(|ch| ch.symbol.is_some())
                .map(|ch| (ch.show(c), ch.path))
                .collect(),
            (None, _) => Vec::new(),
        };
        let mut files: Vec<String> = Vec::new();
        for (_, p) in &changes {
            if !files.contains(p) {
                files.push(p.clone());
            }
        }
        let shown: Vec<&str> = changes.iter().take(5).map(|(s, _)| s.as_str()).collect();
        if shown.is_empty() {
            b.add(&format!(
                "worth remembering? pg write --error {:?} --cause \"...\" --fix \"...\"",
                one_line(line, 120)
            ));
        } else {
            let files: Vec<String> = files.iter().take(5).cloned().collect();
            b.add(&format!(
                "fixed: no note written. To keep the verified fix: pg write --error {:?} --cause \"...\" --fix \"...: {}\" --files {}",
                one_line(line, 120), shown.join(", "), files.join(",")
            ));
        }
        state.record(Did::Fixed { line: line.clone(), tests: verdict.fixed.clone() })?;
    }

    state.record_run(&run)?;
    let run_event =
        state.record_numbered(Did::Run { command: command.clone(), passed: exit == 0, failing: run.failing.len() })?;
    if let Some(skill) = skill_check {
        if exit == 0 && run.passed > 0 && run.failing.is_empty() && !run.code.is_empty() && skill.current(project) {
            skill.report(&state, run_event)?;
            b.add("Skill use reported: the recorded command reported a passing check on unchanged linked source.");
        } else {
            b.add("Skill use not recorded: a command-reported pass, matching checkout and current opened revision are required.");
        }
    }
    if let Some(name) = &a.measure {
        for line in measured(cx, project, name, exit, &output)? {
            b.add(&line);
        }
    }
    // a test that failed and passed with the same code: a draft record
    let recent: Vec<Run> = std::iter::once(run.clone()).chain(history.iter().cloned()).collect();
    if !crate::kernel::errors::flaky(&recent).is_empty() {
        for line in super::act::flaky_records(project, &state, &command)? {
            b.add(&line);
        }
    }
    for line in super::perceive::news(project, &state)? {
        b.add(&line);
    }
    if a.json {
        let path = log.keep(&output).map(|p| p.display().to_string());
        print_json(&run, counts.as_ref(), &verdict, timed_out, path, &b);
        exit_with(exit);
    }
    finish(&b, exit);
}

/// ": 2 failing, 40 passed, 1 skipped (node's count)": the test tool's own
/// numbers when it said them, else the lines pg read.
fn tests_said(counts: Option<&parse::Counts>, run: &Run) -> String {
    match counts {
        Some(c) if c.passed + c.failed + c.skipped > 0 => {
            let mut parts = Vec::new();
            if c.failed > 0 {
                parts.push(format!("{} failing", c.failed));
            }
            parts.push(format!("{} passed", c.passed));
            if c.skipped > 0 {
                parts.push(format!("{} skipped", c.skipped));
            }
            format!(": {} ({}'s count)", parts.join(", "), c.tool)
        }
        _ if run.failing.is_empty() && run.passed == 0 => String::new(),
        _ if run.failing.is_empty() => format!(": {} passed", run.passed),
        _ => format!(": {} failing, {} passed", run.failing.len(), run.passed),
    }
}

/// pg run --json: what a program reading it needs, the counts as the test
/// tool said them.
fn print_json(
    run: &Run,
    counts: Option<&parse::Counts>,
    v: &testrun::Verdict,
    timed_out: bool,
    log: Option<String>,
    b: &Budget,
) {
    let counts = match counts {
        Some(c) => serde_json::json!({"passed": c.passed, "failed": c.failed, "skipped": c.skipped, "from": c.tool}),
        None => {
            serde_json::json!({"passed": run.passed, "failed": run.failing.len(), "skipped": null, "from": "lines"})
        }
    };
    let out = serde_json::json!({
        "command": run.command,
        "exit": run.exit,
        "seconds": (run.seconds * 10.0).round() / 10.0,
        "timed_out": timed_out,
        "tests": counts,
        "failing": run.failing,
        "new": v.new,
        "failing_already": v.already.iter().map(|(t, n)| serde_json::json!({"test": t, "runs": n})).collect::<Vec<_>>(),
        "flaky": v.flaky,
        "fixed": v.fixed,
        "errors": run.errors,
        "log": log,
        "said": b.out.lines().collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
}

/// Prints and ends with the command's exit code.
fn finish(b: &Budget, exit: i32) -> ! {
    print!("{}", b.out);
    exit_with(exit)
}

fn exit_with(exit: i32) -> ! {
    let _ = std::io::stdout().flush();
    std::process::exit(if exit == 0 { 0 } else { exit.clamp(1, 255) });
}

/// The output made short (testrun/compact.rs): its errors wherever they
/// are, warnings grouped, repeats and progress lines counted, its end; as
/// much as fits. When some was left out, the whole output is kept in this
/// run's own file the agent can read.
fn tail(b: &mut Budget, output: &str, lines: usize, log: &mut Log) {
    let mut shown = testrun::compact::compact(output, lines);
    let total = output.lines().filter(|l| !l.trim().is_empty()).count();
    let short = shown.len() < total;
    while !shown.is_empty() && !b.add(&format!("output:\n{}", shown.join("\n"))) {
        shown.remove(0);
    }
    if short && let Some(path) = log.keep(output) {
        b.add(&format!("(all {total} lines: {})", path.display()));
    }
}

/// The note memory has about an error line, with its fix.
pub(super) fn known(index: &Index, project: &crate::project::Project, line: &str) -> Result<Option<String>> {
    let Some(path) = record::known_error(index, line)? else { return Ok(None) };
    let note = Note::parse(&files::read_text(&project.dir.join(&path))?);
    // a draft pg wrote (cli/act.rs): offered while young, marked as such
    let draft = match super::act::draft_state(&note) {
        Some(false) => return Ok(None),
        Some(true) => " (a draft pg wrote: the change that fixed it, no cause yet)",
        None => "",
    };
    let id = format!("{}{draft}", note.id().unwrap_or("?"));
    let seen =
        note.props.text("seen").and_then(|s| s.parse::<i64>().ok()).map(|n| format!(" (seen {})", count(n, "time")));
    // the fix is what the agent needs: in full, up to a short paragraph
    let fix = note.section("Fix").map(|f| one_line(&f, 300)).unwrap_or_else(|| one_line(&note.body, 300));
    // how the fix did when it was shown before (state/outcome.rs)
    let track = State::open(project).and_then(|s| s.track(&id)).ok().and_then(|t| t.describe());
    let track = track.map(|t| format!("{t}; ")).unwrap_or_default();
    Ok(Some(format!("{id}{}: fix: {fix} ({track}pg read {id})", seen.unwrap_or_default())))
}

/// Keeps the numbers of a run that went well in their note, and tells them
/// against the last ones.
fn measured(
    cx: &Context,
    project: &crate::project::Project,
    name: &str,
    exit: i32,
    output: &str,
) -> Result<Vec<String>> {
    if exit != 0 {
        return Ok(vec!["not measured: the command failed".into()]);
    }
    let values = testrun::measure::read(output);
    if values.is_empty() {
        return Ok(vec!["not measured: no number with a unit (12.3 ms) or a name (frames: 60) in the output".into()]);
    }
    let slug = crate::project::names::slug(name);
    if slug.is_empty() {
        return Err(fail(USAGE, "--measure takes a name: --measure \"frame time\""));
    }
    let commit =
        crate::code::head_commit(&cx.home, project).map(|c| format!(" · {}", c.chars().take(9).collect::<String>()));
    let heading = format!("{}{}", crate::output::date_time(crate::output::now()), commit.unwrap_or_default());
    let rel = format!("measurements/{slug}.md");
    let (_, said) = crate::index::update_note(project, &rel, |n, exists, _| {
        if !exists {
            n.props.set_text("title", one_line(name, 80));
        }
        let (body, said) = testrun::measure::add(&n.body, &heading, &values);
        n.body = body;
        Ok(said)
    })?;
    let mut out = vec![format!("measured, kept in measurements/{slug}:")];
    out.extend(said);
    Ok(out)
}

/// Earlier runs looked through for the same error.
const LOOK_BACK: usize = 200;
/// Failing runs an error held out for before it is worth a record.
const HELD_OUT: usize = 2;

/// Whether an error is worth a record: it held out against more than one
/// attempt, or it is back after the command passed. A slip fixed at the
/// first attempt teaches the next conversation nothing.
/// `earlier`: the runs before this one, the latest first.
fn worth_keeping(line: &str, earlier: &[Run]) -> bool {
    let sig = record::signature::normalize(line);
    let mut seen = 0;
    let mut passed: Vec<&str> = Vec::new();
    for r in earlier {
        if r.exit == 0 {
            passed.push(&r.command);
        } else if r.errors.iter().any(|e| record::signature::normalize(e) == sig) {
            seen += 1;
            if seen >= HELD_OUT || passed.contains(&r.command.as_str()) {
                return true;
            }
        }
    }
    false
}

/// The record id a `known` line is about, when it is in this project.
pub(super) fn known_id(known: &str) -> Option<&str> {
    if known.starts_with("in project ") {
        return None;
    }
    known.split([' ', ':']).next().filter(|id| !id.is_empty())
}

/// The fix another project's memory has for an error line: environment
/// errors (a locked database, line endings, a busy port) repeat across
/// projects.
pub(super) fn known_elsewhere(cx: &Context, here: &crate::project::Project, line: &str) -> Result<Option<String>> {
    for p in cx.home.projects().iter().filter(|p| p.name != here.name) {
        let index = Index::open(p)?;
        if let Some(k) = known(&index, p, line)? {
            return Ok(Some(format!(
                "in project {}: {}",
                p.name,
                k.replace("(pg read ", &format!("(pg read {}:", p.name))
            )));
        }
    }
    Ok(None)
}

/// Files changed (by git) in the project's code folders, as output shows them.
pub(super) fn changed_files(code: &CodeIndex) -> Vec<String> {
    code.folders.iter().flat_map(|f| code.changed(f).into_iter().map(|(p, _)| code.display(&f.key, &p))).collect()
}

/// Checked handoffs use only samples taken on both sides of a command.
/// Don't reuse a post-tool hook's hash or one from an older version.
pub(super) const CHECKED: &str = "checkout-v3:";

#[derive(PartialEq, Eq)]
pub(super) struct Checkout {
    pub code: String,
    pub branch: Option<String>,
}

pub(super) fn checkout_state(cx: &Context) -> Option<Checkout> {
    use std::path::Path;
    let project = cx.project.as_ref()?;
    let folders = Links::load(&cx.home).folders_of(&project.name);
    let scope = crate::project::personal::ProjectBoundary::new(&cx.home.root);
    let cwd = cx.cwd.canonicalize().ok()?;
    if scope.excludes_checkout(&cwd) {
        return None;
    }
    let root = git::worktree_root(&cwd)?;
    if !cwd.starts_with(&root) {
        return None;
    }
    // -p selects the plan, not where tests run. Do not certify tests
    // started in an unrelated or nested checkout just because the plan's
    // linked folders themselves happened to be clean.
    let link = folders.iter().find(|key| Path::new(key).canonicalize().ok().as_ref() == Some(&root))?.clone();
    let mut state = fingerprint(folders, Some((&link, &root)), &scope)?;
    state.code.insert_str(0, CHECKED);
    Some(state)
}

/// Sample checkout identities and exact bytes of Git-visible edits.
/// Missing repos, unresolved conflicts, and unsupported or unreadable
/// changed paths mean there is no usable evidence.
fn fingerprint(
    mut folders: Vec<String>,
    current: Option<(&str, &std::path::Path)>,
    scope: &crate::project::personal::ProjectBoundary,
) -> Option<Checkout> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::io::Read;
    use std::path::Path;
    if folders.is_empty() {
        return None;
    }
    folders.sort_unstable();
    let mut hash = DefaultHasher::new();
    current.hash(&mut hash);
    let mut branch = None;
    let mut block = [0u8; 16 * 1024];
    for key in folders {
        let dir = Path::new(&key);
        if scope.data_location(dir)? {
            continue;
        }
        let status = git::checkout_status(dir)?;
        (key.as_str(), status.identity).hash(&mut hash);
        if current.is_some_and(|(linked, _)| linked == key) {
            branch = status.branch;
        }
        for p in status.paths {
            let relative = Path::new(&p);
            if !relative.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
                return None;
            }
            let path = dir.join(relative);
            if scope.data_location(&path)? || scope.excludes(&path) {
                continue;
            }
            p.hash(&mut hash);
            let meta = match path.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    "deleted".hash(&mut hash);
                    continue;
                }
                Ok(m) if m.is_file() => m,
                _ => return None,
            };
            let modified = meta.modified().ok()?;
            meta.len().hash(&mut hash);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode().hash(&mut hash);
            }
            let mut file = std::fs::File::open(path).ok()?;
            loop {
                let n = file.read(&mut block).ok()?;
                if n == 0 {
                    break;
                }
                hash.write(&block[..n]);
            }
            let end = file.metadata().ok()?;
            if end.len() != meta.len() || end.modified().ok()? != modified {
                return None;
            }
        }
    }
    Some(Checkout { code: format!("{:x}", hash.finish()), branch })
}

/// The functions changed (by git) now, each with the hash of its body:
/// "payments/refund.go#Refund=9f3a1c2b". Kept with the run, so a later run
/// that passes can tell what changed after this one.
pub(super) fn changed_symbols(code: &CodeIndex) -> Vec<String> {
    crate::code::work::changed(code)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|c| {
            let s = c.symbol.as_ref()?;
            Some(format!("{}#{}={:x}", code.display(&c.folder, &c.path), s.qualified, s.body_hash))
        })
        .collect()
}

/// The command as one line for the shell: a single argument is a line
/// already; several are the words of one command, each quoted when the shell
/// would read it as more than itself. A secret's $NAME still counts.
fn join(args: &[String]) -> String {
    if args.len() == 1 {
        return args[0].clone();
    }
    if cfg!(not(windows)) {
        return args.iter().map(|a| word(a)).collect::<Vec<_>>().join(" ");
    }
    args.iter()
        .map(|a| {
            if a.contains(char::is_whitespace) || a.is_empty() {
                format!("\"{}\"", a.replace('"', "\\\""))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One word of a command for sh. What is only an operator (`&&`, `|`,
/// `2>&1`, `>out.txt`) stays one, for a line given as words.
fn word(a: &str) -> String {
    static OPERATOR: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(&&|\|\|?|;|&|\d*>&\d|(\d*|&)(>>?|<)[\w./~+-]*|[\w./+-]+;)$").expect("operator pattern")
    });
    let quoted = a.is_empty() || a.contains(|c: char| c.is_whitespace() || "|&;()<>'\"`\\".contains(c));
    if !quoted || OPERATOR.is_match(a) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut chars = a.chars().peekable();
    while let Some(c) = chars.next() {
        let names = |c: &char| c.is_ascii_alphabetic() || matches!(c, '_' | '{');
        if matches!(c, '"' | '\\' | '`') || (c == '$' && !chars.peek().is_some_and(names)) {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// cmd /C, passing the line as it is (cmd has its own quoting).
#[cfg(windows)]
fn shell(command: &str) -> std::process::Command {
    let mut c = std::process::Command::new("cmd");
    std::os::windows::process::CommandExt::raw_arg(&mut c, format!("/C {command}"));
    c
}

#[cfg(not(windows))]
fn shell(command: &str) -> std::process::Command {
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new("sh");
    c.args(["-c", command]);
    c.process_group(0); // its own group: a timeout stops everything it started
    c
}

/// How long the output may be quiet after the command ended before a
/// process it left behind (a server started with `&`) is not waited for.
const LEFT_RUNNING: std::time::Duration = std::time::Duration::from_secs(2);

/// Runs a command line in the shell; its exit code and its output (stdout
/// and stderr as they came).
fn execute(
    command: &str,
    cwd: &std::path::Path,
    secrets: &[crate::project::env::Secret],
    timeout: u64,
) -> Result<(i32, String, bool)> {
    let mut c = shell(command);
    let mut child = c
        .current_dir(cwd)
        .envs(secrets.iter().map(|s| (s.name.as_str(), s.value.as_str())))
        // nothing to answer a question with: a command that asks fails
        // instead of waiting forever
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("start the command")?; // its line may hold secrets: not repeated
    let kept = Arc::new(Mutex::new(Kept::default()));
    let readers: Vec<_> = [
        child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|r| {
        let kept = Arc::clone(&kept);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(r);
            let mut buf = Vec::new();
            // lines as bytes: output that is not UTF-8 is read, not dropped
            while reader.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                let line = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
                kept.lock().expect("output lock").push(line);
                buf.clear();
            }
        })
    })
    .collect();
    let deadline = Instant::now() + std::time::Duration::from_secs(timeout.max(1));
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (Some(status), false);
        }
        if Instant::now() >= deadline {
            kill_tree(&mut child);
            break (child.wait().ok(), true);
        }
        // most commands pg runs end within a moment: looked at often then
        let waited = deadline.saturating_duration_since(Instant::now());
        let early = std::time::Duration::from_secs(timeout.max(1)).saturating_sub(waited).as_millis() < 200;
        std::thread::sleep(std::time::Duration::from_millis(if early { 2 } else { 25 }));
    };
    let ended = Instant::now();
    // the rest of its output; a process it left running keeps the pipe open
    // and is not waited for once it says nothing more
    let mut seen = 0;
    let mut quiet = Instant::now();
    while !readers.iter().all(|r| r.is_finished()) {
        let now = Instant::now();
        let lines = kept.lock().expect("output lock").seen;
        if lines != seen {
            (seen, quiet) = (lines, now);
        }
        if now.duration_since(quiet) >= LEFT_RUNNING || (now >= deadline && now.duration_since(ended) >= LEFT_RUNNING) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let out = kept.lock().expect("output lock").text();
    let code = if timed_out { TIMED_OUT } else { status.map_or(1, exit_code) };
    Ok((code, out, timed_out))
}

/// A program's exit code; one ended by a signal has 128 and its number, as
/// a shell says it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + signal;
    }
    status.code().unwrap_or(1)
}

/// The output kept: the first lines, then the last ones, with how many were
/// left out between.
#[derive(Default)]
struct Kept {
    head: Vec<String>,
    tail: std::collections::VecDeque<String>,
    dropped: usize,
    /// Lines that came, kept or not.
    seen: usize,
}

impl Kept {
    fn push(&mut self, line: String) {
        self.seen += 1;
        let line =
            if line.len() > 2_000 { format!("{}...", line.chars().take(2_000).collect::<String>()) } else { line };
        if self.head.len() < HEAD_LINES {
            self.head.push(line);
            return;
        }
        self.tail.push_back(line);
        if self.tail.len() > TAIL_LINES {
            self.tail.pop_front();
            self.dropped += 1;
        }
    }

    fn text(&self) -> String {
        let mut lines: Vec<String> = self.head.clone();
        if self.dropped > 0 {
            lines.push(format!("... {} lines left out ...", self.dropped));
        }
        lines.extend(self.tail.iter().cloned());
        lines.join("\n")
    }
}

/// Stops the command and every process it started (a test runner's
/// workers would outlive the shell otherwise).
fn kill_tree(child: &mut std::process::Child) {
    let pid = child.id().to_string();
    if cfg!(windows) {
        let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &pid]).output();
    } else {
        let _ = std::process::Command::new("kill").args(["-KILL", &format!("-{pid}")]).output();
    }
    let _ = child.kill();
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/run.rs"]
mod tests;
