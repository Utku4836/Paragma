//! pg setup --autonomy: the autonomous mode's switch and settings (the
//! same as the interface's Autonomous mode section).
//!
//! ```text
//! pg setup --autonomy status                 how it is set, what it did lately
//! pg setup --autonomy on --allow writes,conversations,code
//! pg setup --autonomy off                    pg works as before; nothing deleted
//! pg setup --autonomy dry                    decides and logs, changes nothing
//! pg setup --autonomy-key -                  the key, from stdin (tested at once, never shown)
//! pg setup --autonomy off --this-project     off for this project only
//! pg setup --job-off tidy                    one kind of work off (--job-on back)
//! ```

use super::{Context, USAGE, fail};
use crate::decide::settings::{self, JOBS, Mode, PROVIDERS, SOURCES, Settings};
use crate::output::{ago, now};
use anyhow::Result;
use std::io::Read;

pub struct Change<'a> {
    pub mode: Option<&'a str>,
    pub key: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub allow: &'a [String],
    pub job_off: &'a [String],
    pub job_on: &'a [String],
    pub this_project: bool,
}

pub fn run(cx: &Context, c: Change) -> Result<()> {
    let mut s = Settings::load(&cx.home);
    let mut changed = false;
    if let Some(p) = c.provider {
        let Some((name, model, _)) = PROVIDERS.iter().find(|(n, _, _)| *n == p) else {
            let names: Vec<&str> = PROVIDERS.iter().map(|(n, _, _)| *n).collect();
            return Err(fail(USAGE, format!("providers: {}", names.join(", "))));
        };
        s.provider = name.to_string();
        s.model = model.to_string();
        changed = true;
    }
    if let Some(k) = c.key {
        let value = if k == "-" {
            let mut v = String::new();
            std::io::stdin().read_to_string(&mut v)?;
            v.trim().to_string()
        } else {
            k.trim().to_string()
        };
        settings::set_key(&cx.home, s.key_var(), &value)?;
        if value.is_empty() {
            println!("ok the key of {} is out", s.provider);
        } else {
            println!("ok the key of {} is kept on this computer only (never synced, never shown)", s.provider);
            println!("{}", test_key(&s, &value));
        }
    }
    for a in c.allow {
        for src in a.split(',').map(str::trim).filter(|x| !x.is_empty()) {
            if let Some(off) = src.strip_prefix('-') {
                s.allowed.retain(|x| x != off);
            } else if src == "all" {
                s.allowed = SOURCES.iter().map(|(n, _)| n.to_string()).collect();
            } else if src == "none" {
                s.allowed.clear();
            } else if SOURCES.iter().any(|(n, _)| *n == src) {
                if !s.allowed.iter().any(|x| x == src) {
                    s.allowed.push(src.to_string());
                }
            } else {
                let names: Vec<&str> = SOURCES.iter().map(|(n, _)| *n).collect();
                return Err(fail(USAGE, format!("sources: {}, all, none", names.join(", "))));
            }
            changed = true;
        }
    }
    for (list, off) in [(c.job_off, true), (c.job_on, false)] {
        for j in list.iter().flat_map(|x| x.split(',')).map(str::trim).filter(|x| !x.is_empty()) {
            if !JOBS.iter().any(|(n, _)| *n == j) {
                let names: Vec<&str> = JOBS.iter().map(|(n, _)| *n).collect();
                return Err(fail(USAGE, format!("kinds of work: {}", names.join(", "))));
            }
            s.jobs_off.retain(|x| x != j);
            if off {
                s.jobs_off.push(j.to_string());
            }
            changed = true;
        }
    }
    match c.mode {
        None | Some("status") => {}
        Some(m @ ("on" | "off" | "dry")) if c.this_project => {
            let p = cx.need_project()?;
            s.projects_off.retain(|x| *x != p.name);
            if m == "off" {
                s.projects_off.push(p.name.clone());
            }
            changed = true;
        }
        Some("on") => {
            s.mode = Mode::On;
            changed = true;
        }
        Some("dry") => {
            s.mode = Mode::Dry;
            changed = true;
        }
        Some("off") => {
            s.mode = Mode::Off;
            changed = true;
        }
        Some(other) => return Err(fail(USAGE, format!("--autonomy on, off, dry or status, not {other:?}"))),
    }
    if changed {
        s.save(&cx.home)?;
        // the system's scheduler wakes pg while no conversation does
        let scheduled = match s.mode {
            Mode::Off => schedule(false),
            _ => schedule(true),
        };
        if let Err(e) = scheduled {
            println!("the system's scheduler could not be set ({e}): pg still works after its commands and hooks");
        }
    }
    status(cx, &Settings::load(&cx.home));
    Ok(())
}

/// One small request with the key: works, or why not.
fn test_key(s: &Settings, key: &str) -> String {
    let q = crate::decide::questions::only_ack("t");
    match crate::decide::provider::ask_within(s, key, "ok", &[q], 20) {
        Ok(_) => format!("the key works ({} answered)", s.model),
        Err(crate::decide::provider::Trouble::Key(e)) => format!("the key does not work: {e}"),
        Err(crate::decide::provider::Trouble::Later(e)) => format!("could not test the key now: {e}"),
        Err(crate::decide::provider::Trouble::Bad(e)) => format!("the provider refused the test: {e}"),
    }
}

pub fn status(cx: &Context, s: &Settings) {
    let mode = match s.mode {
        Mode::Off => "off (pg works as before)",
        Mode::Dry => "dry (decides and logs, changes nothing)",
        Mode::On | Mode::Now => "on",
    };
    println!("autonomous mode: {mode}");
    let key = settings::key(&cx.home, s.key_var()).is_some();
    println!(
        "model: {} ({}), key: {}",
        s.model,
        s.provider,
        if key { "set" } else { "none (pg setup --autonomy-key -)" }
    );
    let allowed: Vec<String> = SOURCES
        .iter()
        .map(|(n, what)| format!("{} {n} ({what})", if s.allowed.iter().any(|a| a == n) { "[x]" } else { "[ ]" }))
        .collect();
    println!("sent to the model, only what is allowed (--allow writes,conversations,code):");
    for a in allowed {
        println!("  {a}");
    }
    if s.allowed.is_empty() && s.mode != Mode::Off {
        println!("  nothing is allowed yet, so nothing is sent");
    }
    if s.provider == "gemini" {
        println!("  (on Gemini's free tier Google may use what is sent to improve its products; a paid key does not)");
    }
    let jobs: Vec<String> = JOBS
        .iter()
        .map(|(n, what)| format!("{} {n}: {what}", if s.jobs_off.iter().any(|j| j == n) { "[ ]" } else { "[x]" }))
        .collect();
    println!("kinds of work (--job-off / --job-on):");
    for j in jobs {
        println!("  {j}");
    }
    if !s.projects_off.is_empty() {
        println!("off in: {}", s.projects_off.join(", "));
    }
    println!("sure enough to act: {:.0}%; to ask: {:.0}% (below: nothing)", s.act * 100.0, s.ask * 100.0);
    if let Some(p) = &cx.project
        && let Ok(state) = crate::state::State::open(p)
    {
        let week = now() - 7 * 86_400;
        let tally = crate::decide::store::tally(&state, week);
        if !tally.is_empty() {
            let t: Vec<String> = tally.iter().map(|(st, n)| format!("{st} {n}")).collect();
            println!("in {} the last 7 days: {}", p.name, t.join(", "));
        }
        for (at, action, target, sure, st) in crate::decide::store::recent(&state, week, 5) {
            println!("  {} {action} {target} ({:.0}% sure, {st})", ago(at, now()), sure * 100.0);
        }
        let asks = crate::decide::store::open_asks(&state).len();
        if asks > 0 {
            println!("{asks} question(s) wait (pg open shows them; pg write --answer p<n> yes|no)");
        }
        if let Some(t) = state.get("decide:trouble").filter(|t| !t.is_empty()) {
            println!("trouble: {t}");
        }
    }
}

/// The system's scheduler runs `pg tend --all` every 15 minutes (on), or
/// no longer (off).
pub fn schedule(on: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    // a memory somewhere else (tests, a second memory) is not scheduled
    // unless asked: the scheduled pg works on the usual memory
    let elsewhere = std::env::var_os("PARAGMA_HOME").is_some_and(|h| !h.is_empty());
    if std::env::var_os("PARAGMA_NO_SCHEDULE").is_some()
        || (elsewhere && std::env::var_os("PARAGMA_SCHEDULE").is_none())
    {
        return Ok(());
    }
    if cfg!(windows) {
        let name = "Paragma tend";
        if !on {
            let _ = std::process::Command::new("schtasks").args(["/Delete", "/F", "/TN", name]).output();
            return Ok(());
        }
        // conhost --headless: no window comes up every 15 minutes
        let run = format!("conhost.exe --headless \"{}\" tend --all", exe.display());
        let o = std::process::Command::new("schtasks")
            .args(["/Create", "/F", "/SC", "MINUTE", "/MO", "15", "/TN", name, "/TR", &run])
            .output()?;
        if !o.status.success() {
            anyhow::bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
        }
        return Ok(());
    }
    let mark = "# paragma-tend";
    let old = std::process::Command::new("crontab")
        .arg("-l")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let mut lines: Vec<String> = old.lines().filter(|l| !l.contains(mark)).map(str::to_string).collect();
    if on {
        lines.push(format!("*/15 * * * * \"{}\" tend --all >/dev/null 2>&1 {mark}", exe.display()));
    }
    let mut child = std::process::Command::new("crontab").arg("-").stdin(std::process::Stdio::piped()).spawn()?;
    {
        use std::io::Write;
        let mut input = child.stdin.take().ok_or_else(|| anyhow::anyhow!("crontab's input"))?;
        input.write_all(format!("{}\n", lines.join("\n")).as_bytes())?;
    }
    if !child.wait()?.success() {
        anyhow::bail!("crontab refused the change");
    }
    Ok(())
}
