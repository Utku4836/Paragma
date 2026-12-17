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
use crate::decide::discovery;
use crate::decide::settings::{self, JOBS, Mode, PROVIDERS, SOURCES, Settings};
use crate::output::{ago, now};
use anyhow::Result;
use std::io::Read;

pub struct Change<'a> {
    pub mode: Option<&'a str>,
    pub key: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub model: Option<&'a str>,
    pub allow: &'a [String],
    pub job_off: &'a [String],
    pub job_on: &'a [String],
    pub this_project: bool,
    pub orchestration: Option<&'a str>,
    pub commits_file: Option<&'a str>,
    pub token_cap: Option<&'a str>,
}

pub fn run(cx: &Context, c: Change) -> Result<()> {
    let changes_settings = c.mode.is_some_and(|m| m != "status")
        || c.key.is_some()
        || c.provider.is_some()
        || c.model.is_some()
        || !c.allow.is_empty()
        || !c.job_off.is_empty()
        || !c.job_on.is_empty()
        || c.orchestration.is_some()
        || c.commits_file.is_some()
        || c.token_cap.is_some();
    if !changes_settings {
        status(cx, &Settings::load(&cx.home));
        return Ok(());
    }
    // Collect input before acquiring the settings lock. Any requested
    // provider check runs after the settings and key update has committed.
    let key = c.key.map(read_key).transpose()?;
    let reset_sharing = c.mode == Some("off") && !c.this_project && c.allow == ["none"];
    let s = Settings::edit_or_recover(&cx.home, key.as_deref(), reset_sharing, |s| apply_settings(cx, &c, s))?;
    if let Some(value) = key {
        if value.is_empty() {
            println!("ok the locally saved key of {} is removed", s.provider);
            if settings::key(&cx.home, s.key_var()).is_some() {
                println!("{} in the environment is still active; remove it from the shell to turn it off", s.key_var());
            }
        } else {
            println!("ok the key of {} is kept on this computer only (never synced, never shown)", s.provider);
            println!("{}", discovery::test_key(&cx.home, &s, &value).1);
            if settings::key(&cx.home, s.key_var()).is_some_and(|k| k != value) {
                println!("{} in the environment overrides this saved key", s.key_var());
            }
        }
    } else if c.model.is_some()
        && let Some(k) = settings::key(&cx.home, s.key_var())
    {
        println!("{}", discovery::test_key(&cx.home, &s, &k).1);
    }
    status(cx, &Settings::load(&cx.home));
    Ok(())
}

fn read_key(arg: &str) -> Result<String> {
    if arg != "-" {
        return Ok(arg.trim().to_string());
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    if input.trim().is_empty() {
        return Err(fail(USAGE, "no key on stdin; use the local key control in pg setup"));
    }
    Ok(input.trim().to_string())
}

fn apply_settings(cx: &Context, c: &Change<'_>, s: &mut Settings) -> Result<bool> {
    let mut changed = false;
    if let Some(p) = c.provider {
        let Some((name, model, _)) = PROVIDERS.iter().find(|(n, _, _)| *n == p) else {
            let names: Vec<&str> = PROVIDERS.iter().map(|(n, _, _)| *n).collect();
            return Err(fail(USAGE, format!("providers: {}", names.join(", "))));
        };
        if s.provider != *name {
            s.provider = name.to_string();
            s.model = model.to_string();
            s.review_model.clear();
            changed = true;
        }
    }
    if let Some(model) = c.model {
        if !discovery::valid_id(model) {
            return Err(fail(USAGE, "use --model auto or a model ID"));
        }
        s.model = model.into();
        changed = true;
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
    for (value, flag, field) in
        [(c.orchestration, "--orchestration", &mut s.layered), (c.commits_file, "--commits-file", &mut s.commits_file)]
    {
        if let Some(v) = value {
            *field = match v {
                "on" => true,
                "off" => false,
                other => return Err(fail(USAGE, format!("{flag} on or off, not {other:?}"))),
            };
            changed = true;
        }
    }
    if let Some(cap) = c.token_cap {
        s.token_cap = match cap {
            "off" | "0" => None,
            n => Some(n.parse::<u64>().map_err(|_| fail(USAGE, format!("--token-cap a number or off, not {n:?}")))?),
        };
        changed = true;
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
    Ok(changed)
}

pub fn status(cx: &Context, s: &Settings) {
    let mode = match s.mode {
        Mode::Off => "off (pg works as before)",
        Mode::Dry => "dry (decides and logs, changes nothing)",
        Mode::On | Mode::Now => "on",
    };
    println!("autonomous mode: {mode}");
    if s.binding_pending() {
        println!("{}", settings::RECOVER_BINDING);
    }
    let key = (!s.binding_pending()).then(|| settings::key(&cx.home, s.key_var())).flatten();
    println!(
        "model: {} ({}), key: {}",
        discovery::status(&cx.home, s, key.as_deref()),
        s.provider,
        if s.binding_pending() {
            "paused"
        } else if key.is_some() {
            "set"
        } else {
            "none (pg setup --autonomy-key -)"
        }
    );
    let allowed: Vec<String> = SOURCES
        .iter()
        .map(|(n, what)| format!("{} {n} ({what})", if s.allowed.iter().any(|a| a == n) { "[x]" } else { "[ ]" }))
        .collect();
    println!("model sources (--allow writes,code; the legacy conversations value is inactive):");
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
    println!(
        "orchestration: {} (--orchestration on|off)",
        if !s.layered {
            "one model decides and acts".to_string()
        } else {
            let reviewer = s.reviewer();
            format!(
                "layered: the jobs stage, then a separate review pass ({}, same chosen provider)",
                discovery::status(&cx.home, &reviewer, key.as_deref())
            )
        }
    );
    println!(
        "sure enough to act: {:.0}% (a note to its folder {:.0}%, a record replaced {:.0}%, a note archived {:.0}%, then learnt from the answers); to ask: {:.0}% (below: nothing)",
        s.act * 100.0,
        s.base_line("move") * 100.0,
        s.base_line("retire") * 100.0,
        s.base_line("archive") * 100.0,
        s.ask * 100.0
    );
    if let Some(p) = &cx.project
        && let Ok(state) = crate::state::State::open(p)
    {
        let week = now() - 7 * 86_400;
        if let Some(key) = key.as_deref() {
            let meter = crate::decide::decision_metrics(&state, &s.provider, key);
            if !meter.is_empty() {
                println!("recent successful Decision replies (7 days, excluding cache):");
                for row in meter {
                    println!(
                        "  {} {}: {}, {} reported input tokens, {} ms mean",
                        row.role,
                        row.model,
                        if row.calls == 1 { "1 reply".to_string() } else { format!("{} replies", row.calls) },
                        row.tokens,
                        row.mean_ms
                    );
                }
            }
        }
        let tally = crate::decide::store::tally(&state, week);
        if !tally.is_empty() {
            let t: Vec<String> = tally.iter().map(|(st, n)| format!("{st} {n}")).collect();
            println!("in {} the last 7 days: {}", p.name, t.join(", "));
        }
        for (at, _, target, sure, st) in crate::decide::store::recent(&state, week, 5) {
            // what it did by itself, or only asked about (not done)
            let what = match st.as_str() {
                "applied" => "did:",
                "dry" => "would have (dry mode):",
                "failed" => "failed:",
                "rolled_back" => "rolled back:",
                "interrupted" => "incomplete; check manually:",
                _ => "asked, not done:",
            };
            println!("  {} {what} {target} ({:.0}% sure)", ago(at, now()), sure * 100.0);
        }
        let acc = crate::decide::store::accuracy(&state, week);
        if !acc.is_empty() {
            println!(
                "by kind of work, the last 7 days (done by itself / taken back / asked and waiting / answered yes / no):"
            );
            for (job, applied, undone, waiting, yes, no) in acc {
                let fused = if crate::decide::gate::fused(&state, &job) {
                    "  (only asks for now: too much taken back)"
                } else {
                    ""
                };
                println!("  {job}: {applied} / {undone} / {waiting} / {yes} / {no}{fused}");
            }
        }
        println!(
            "work pending: {} queued, {} awaiting review",
            crate::decide::store::count_waiting(&state),
            crate::decide::store::count_staged(&state)
        );
        let asks = crate::decide::store::open_asks(&state);
        if !asks.is_empty() {
            println!("{} question(s) wait (pg write --answer p<n> yes|no):", asks.len());
            for a in asks {
                println!("  p{}. {}", a.id, a.text);
                // why pg asks
                if let Some(v) = crate::decide::store::verdict_of_ask(&state, a.id)
                    .and_then(|fp| crate::decide::store::verdict(&state, &fp))
                {
                    println!("     why: {}", crate::decide::reason_line(&v));
                }
            }
        }
        for line in crate::decide::hook_lines(&state) {
            println!("{line}");
        }
        for (what, name) in [("brief", "a brief"), ("find", "a pg find answer")] {
            if let Some((now_avg, n)) = crate::decide::measured(&state, what, 0) {
                let before = crate::decide::measured(&state, what, 7)
                    .map(|(b, _)| format!(", the week before {b}"))
                    .unwrap_or_default();
                println!("{name}: {now_avg} tokens on average this week ({n} times){before}");
            }
        }
        let today: u64 = state
            .get(&format!("decide:tokens:{}", crate::output::date(crate::output::now())))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        println!(
            "sent to the model today: {today} tokens{}",
            s.token_cap.map(|c| format!(" (cap {c}: --token-cap)")).unwrap_or_default()
        );
        let waiting = crate::decide::store::count_waiting(&state);
        if waiting > 0 {
            println!("{waiting} job(s) wait for the model");
        }
        if let Some(t) = state.get("decide:trouble").filter(|t| !t.is_empty()) {
            println!("trouble: {t}");
        }
    }
}
