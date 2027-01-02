//! The whole setup in a few commands an agent can run for the user: how
//! everything stands (`--list --json`), every setting (`--set`), whether
//! what is set up works (`--check`) and taking it out (`--remove`).

use super::{Style, fail};
use crate::agents::{self, hooks, mcp};
use crate::cli::{Context, USAGE};
use crate::project::Home;
use crate::settings::Settings;
use crate::skills;
use anyhow::{Context as _, Result};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How everything stands, for an agent or a script.
pub fn state(home: &Home) -> Value {
    let apps = mcp::clients();
    let agents: Vec<Value> = agents::known()
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "name": a.name,
                "found": a.installed,
                "instructions": {"file": a.global, "set_up": skills::installed(&a.global)},
                "hooks": {"file": hooks::file(a.id, None), "set_up": hooks::installed(&hooks::file(a.id, None))},
            })
        })
        .collect();
    let apps: Vec<Value> = apps
        .iter()
        .map(|c| json!({"id": c.id, "name": c.name, "found": c.installed, "mcp_set_up": mcp::installed(c)}))
        .collect();
    let places = crate::upgrade::places(home);
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "memory": home.root,
        "agents": agents,
        "mcp_apps": apps,
        "folders_set_up": places.sections.iter().filter(|p| skills::installed(p)).collect::<Vec<_>>(),
        "settings": settings_json(home),
    })
}

pub fn settings_json(home: &Home) -> Value {
    let all = Settings::load(home).all();
    let one = |s: &crate::settings::Setting| (s.key.clone(), json!({"value": s.value, "about": s.about}));
    Value::Object(all.iter().map(one).collect())
}

pub fn settings_text(home: &Home, style: &Style) -> String {
    let mut out = String::from("Settings · pg setup --set <key>=<value>, or <key>=default\n");
    for s in Settings::load(home).all() {
        out.push_str(&format!("  {:<30} {}\n", format!("{} = {}", s.key, s.value), style.dim(s.about)));
    }
    out
}

const ADVISOR: &str = "memory.advisor";
const MODEL: &str = "memory.advisor_model";

/// `key=value`, one or several: all of them or none.
pub fn set(home: &Home, pairs: &[String]) -> Result<()> {
    let mut changes = Vec::new();
    for p in pairs {
        let (k, v) = p.split_once('=').ok_or_else(|| fail(USAGE, format!("{p:?}: give <key>=<value>")))?;
        changes.push((k.trim().to_string(), v.trim().trim_matches('"').to_string()));
    }
    let given =
        |changes: &[(String, String)], key: &str| changes.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let before = Settings::load(home);
    let provider = given(&changes, ADVISOR).unwrap_or(before.advisor.clone());
    let provider = crate::advisor::PROVIDERS.iter().find(|p| p.id == provider);
    let model = given(&changes, MODEL).filter(|m| !m.is_empty() && m != "default");
    if let (Some(model), Some(provider)) = (&model, provider)
        && let Some(key) = provider.a_key(home, None)
        && let Ok(offered) = provider.models(&key)
        && !offered.iter().any(|m| m.name == *model)
    {
        let offered = crate::advisor::names(&offered);
        return Err(fail(
            USAGE,
            format!("{} offers your key no decision model {model:?} (it offers: {offered})", provider.name),
        ));
    }
    // another provider has other models
    if model.is_none() && provider.is_some_and(|p| p.id != before.advisor) {
        changes.push((MODEL.into(), "default".into()));
    }
    Settings::set(home, &changes).map_err(|e| fail(USAGE, e.to_string()))?;
    let mut offers = None;
    if let Some(provider) = provider.filter(|_| given(&changes, ADVISOR).is_some())
        && let Some(key) = provider.a_key(home, None)
    {
        // without a network yet, the first message chooses it
        match crate::advisor::model(home, provider, &key) {
            Ok(_) => changes.push((MODEL.into(), String::new())),
            Err(_) => offers = provider.models(&key).ok(),
        }
    }
    let now = Settings::load(home).all();
    changes.sort();
    changes.dedup_by(|a, b| a.0 == b.0);
    for (key, _) in &changes {
        if let Some(s) = now.iter().find(|s| s.key == *key) {
            println!("ok {} = {}  ({})", s.key, s.value, s.about);
        }
    }
    if let Some(offered) = offers.filter(|o| !o.is_empty()) {
        println!("choose its model: pg setup --set {MODEL}=<name>; it offers {}", crate::advisor::names(&offered));
    }
    if let Some(provider) = provider.filter(|_| given(&changes, ADVISOR).is_some()) {
        let without = crate::advisor::without_a_key(home);
        if !without.is_empty() {
            println!(
                "it works in projects that keep a key for it; without one: {}. Each with: {}",
                without.join(", "),
                provider.give_a_key()
            );
        }
    }
    Ok(())
}

/// One thing looked at: what, where, whether it works, and what to do.
struct Found {
    what: String,
    ok: bool,
    said: String,
}

/// What the trial's note says; no user has it.
const NOTE: &str = "The trial greenhouse is watered every morning at seven.";
const QUESTION: &str = "when do we water the trial greenhouse?";
const WAIT: Duration = Duration::from_secs(40);

/// Tries what is set up the way the agents use it: each hook's own command
/// line is run, on a memory made for the trial, and has to bring a note
/// back; each MCP server is started and asked for its tools. The user's
/// memory is not touched.
pub fn check(cx: &Context, style: &Style, only: Option<&str>, as_json: bool) -> Result<()> {
    let wanted = |id: &str| only.is_none_or(|o| o == "all" || o == id);
    let places = crate::upgrade::places(&cx.home);
    let mut found = Vec::new();
    for file in places.sections.iter().filter(|f| skills::installed(f)) {
        let of = agents::known().into_iter().find(|a| a.global == *file || file.ends_with(a.folder_file));
        if of.as_ref().is_some_and(|a| !wanted(a.id)) {
            continue;
        }
        let ok = skills::up_to_date(file);
        found.push(Found {
            what: format!("instructions {}", agents::short(file)),
            ok,
            said: if ok { "this version's" } else { "of another version: pg setup --update" }.into(),
        });
    }
    for (_, file) in places.hooks.iter().filter(|(a, _)| wanted(a)) {
        if let Some(why) = crate::damage::bad_json(file) {
            found.push(Found { what: format!("hooks {}", agents::short(file)), ok: false, said: why });
        }
    }
    if only.is_none_or(|o| o == "all") {
        for (ok, said) in crate::program::state() {
            found.push(Found { what: "program".into(), ok, said });
        }
    }
    let trial = Trial::new()?;
    for (agent, file) in places.hooks.iter().filter(|(a, f)| wanted(a) && hooks::installed(f)) {
        let tried = hooks::command(agent, file).context("no command of pg in it").and_then(|c| trial.hook(agent, &c));
        found.push(Found {
            what: format!("hooks {}", agents::short(file)),
            ok: tried.is_ok(),
            said: match tried {
                Ok(ms) if agent == "codex" => {
                    format!("gave the trial note back ({ms} ms); Codex runs them once you allow them in /hooks")
                }
                Ok(ms) => format!("gave the trial note back ({ms} ms)"),
                Err(e) => format!("{}: pg setup --update", crate::output::error_text(&e)),
            },
        });
    }
    for c in mcp::clients().into_iter().filter(|c| wanted(c.id) && mcp::installed(c)) {
        let tried = mcp::command(&c).context("no command in it").and_then(|cmd| trial.server(&cmd));
        found.push(Found {
            what: format!("MCP server {}", c.name),
            ok: tried.is_ok(),
            said: match tried {
                Ok(n) => format!("starts and offers {}", crate::output::count(n as i64, "tool")),
                Err(e) => format!("{}: pg setup --update", crate::output::error_text(&e)),
            },
        });
    }
    if only.is_none_or(|o| o == "all")
        && let Some(project) = cx.project.as_ref()
        && let Some(provider) = crate::advisor::chosen(&Settings::load(&cx.home))
    {
        let keys = crate::project::env::everywhere(project, &cx.code_dirs(project));
        let started = std::time::Instant::now();
        let tried = match provider.key(&keys) {
            Some(key) => crate::advisor::model(&cx.home, provider, key)
                .and_then(|m| provider.weigh(key, &m, "hello", &[]).map(|_| m))
                .map_err(|e| crate::output::error_text(&e)),
            None => Err(format!("project {} keeps no key for it: {}", project.name, provider.give_a_key())),
        };
        found.push(Found {
            what: format!("advisor in {}", project.name),
            ok: tried.is_ok(),
            said: match tried {
                Ok(model) => format!("{model} answered ({} ms)", started.elapsed().as_millis()),
                Err(e) => format!("{e}; until then the search on this computer decides"),
            },
        });
    }
    let bad = found.iter().filter(|f| !f.ok).count();
    if as_json {
        let all: Vec<Value> = found.iter().map(|f| json!({"what": f.what, "works": f.ok, "said": f.said})).collect();
        println!("{}", serde_json::to_string_pretty(&json!({"works": bad == 0 && !all.is_empty(), "checked": all}))?);
    } else if found.is_empty() {
        println!("nothing of Paragma's set up here yet: pg setup guide");
    } else {
        for f in &found {
            println!("  {} {}  {}", if f.ok { style.ok("✓") } else { style.bad("✗") }, f.what, style.dim(&f.said));
        }
        if bad == 0 {
            println!("Everything set up works. Start a new conversation for the agent to load it.");
        }
    }
    if bad > 0 {
        return Err(fail(crate::cli::NOT_FOUND, format!("{bad} of {} not working", found.len())));
    }
    Ok(())
}

/// A memory of its own with one note, taken away at the end.
struct Trial {
    dir: PathBuf,
}

impl Drop for Trial {
    fn drop(&mut self) {
        let _ = crate::safe::remove_tree(&self.dir);
    }
}

impl Trial {
    fn new() -> Result<Trial> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let t = Trial { dir: std::env::temp_dir().join(format!("paragma-trial-{}-{nanos}", std::process::id())) };
        crate::safe::create_dir(&t.folder())?;
        let exe = std::env::current_exe()?;
        for args in [&["open", "trial", "--goal", "Try the setup"][..], &["write", "garden/water", NOTE][..]] {
            let mut c = Command::new(&exe);
            c.args(args);
            let (out, ok) = t.run(c, None)?;
            anyhow::ensure!(ok, "the trial memory could not be made: {out}");
        }
        Ok(t)
    }

    fn folder(&self) -> PathBuf {
        self.dir.join("trial")
    }

    /// Runs a command on the trial's memory: its output, and whether it went
    /// well. One that does not end in time is stopped.
    fn run(&self, mut c: Command, input: Option<&str>) -> Result<(String, bool)> {
        let mut child = c
            .current_dir(self.folder())
            .env("PARAGMA_HOME", self.dir.join("memory"))
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_VECTORS", "now")
            .env("PARAGMA_PATIENCE_MS", "20000")
            .env_remove("PARAGMA_PROJECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("{} does not start", c.get_program().to_string_lossy()))?;
        if let Some(mut stdin) = child.stdin.take() {
            // a program that does not read it has said what it had to say
            let _ = stdin.write_all(input.unwrap_or("").as_bytes());
        }
        let mut stdout = child.stdout.take().context("no output")?;
        let read = std::thread::spawn(move || {
            let mut t = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stdout, &mut t);
            String::from_utf8_lossy(&t).into_owned()
        });
        let start = Instant::now();
        let ok = loop {
            if let Some(s) = child.try_wait()? {
                break s.success();
            }
            if start.elapsed() > WAIT {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("no answer in {} s", WAIT.as_secs());
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        Ok((read.join().unwrap_or_default(), ok))
    }

    /// A message to the agent's hook as the agent sends it: how long the
    /// trial note took to come back.
    fn hook(&self, agent: &str, command: &[String]) -> Result<u128> {
        let session = format!("trial-{agent}");
        let event = if agent == "antigravity" {
            json!({"hookEventName": "PreInvocation", "conversationId": session, "cwd": self.folder(), "lastUserInput": QUESTION})
        } else {
            json!({"hook_event_name": "UserPromptSubmit", "session_id": session, "cwd": self.folder(), "prompt": QUESTION})
        };
        let (program, args) = command.split_first().context("no command")?;
        let mut c = Command::new(program);
        c.args(args);
        let start = Instant::now();
        let (out, _) = self.run(c, Some(&event.to_string()))?;
        anyhow::ensure!(out.contains("trial greenhouse"), "it ran, but the trial note did not come back");
        Ok(start.elapsed().as_millis())
    }

    /// The number of tools the server offers.
    fn server(&self, command: &[String]) -> Result<usize> {
        let (program, args) = command.split_first().context("no command")?;
        let mut c = Command::new(program);
        c.args(args);
        let hello = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"pg-setup","version":env!("CARGO_PKG_VERSION")}}});
        let tools = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
        let (out, _) = self.run(c, Some(&format!("{hello}\n{tools}\n")))?;
        out.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| v["id"] == 2)
            .and_then(|v| v["result"]["tools"].as_array().map(Vec::len))
            .filter(|n| *n > 0)
            .context("it started, but did not list its tools")
    }
}

/// Takes out what pg set up for these agents (all of them without one),
/// and nothing else: the memory stays. `preview`: only what it would do.
pub fn remove(cx: &Context, style: &Style, only: Option<&str>, preview: bool) -> Result<()> {
    let everything = only.is_none_or(|o| o == "all");
    let wanted = |id: &str| everything || only == Some(id);
    let places = crate::upgrade::places(&cx.home);
    let mut done: Vec<(String, Result<()>)> = Vec::new();
    let mut act = |what: String, run: &dyn Fn() -> Result<()>| {
        done.push((what, if preview { Ok(()) } else { run() }));
    };
    for (agent, file) in places.hooks.iter().filter(|(a, f)| wanted(a) && hooks::installed(f)) {
        act(format!("{agent} hooks in {}", agents::short(file)), &|| hooks::remove(file).map(drop));
    }
    for (agent, file) in places.hooks.iter().filter(|(a, f)| wanted(a) && hooks::unreadable(f)) {
        act(format!("{agent} hooks in {}", agents::short(file)), &|| {
            anyhow::bail!("the file is not valid JSON: correct it, then run this again; nothing in it was changed")
        });
    }
    for file in places.sections.iter().filter(|f| skills::installed(f)) {
        // a folder's AGENTS.md is read by several agents: it goes with all of them
        let readers: Vec<&str> = agents::known()
            .iter()
            .filter(|a| if is_global(file) { a.global == *file } else { file.ends_with(a.folder_file) })
            .map(|a| a.id)
            .collect();
        if everything || only.is_some_and(|o| readers == [o]) {
            act(format!("instructions in {}", agents::short(file)), &|| skills::uninstall(file));
        }
    }
    for agent in agents::allow::AGENTS.into_iter().filter(|a| wanted(a)) {
        let file = agents::allow::file(agent);
        if agents::allow::is_set(agent, &file, &cx.home.root) {
            act(format!("what {agent} may do without asking, in {}", agents::short(&file)), &|| {
                agents::allow::remove(agent, &file, &cx.home.root).map(drop)
            });
        }
    }
    for c in mcp::clients().iter().filter(|c| wanted(c.id) && mcp::installed(c)) {
        act(format!("MCP server in {}", c.name), &|| mcp::remove(c).map(drop));
    }
    if everything {
        for p in cx.home.projects() {
            let folders: Vec<PathBuf> =
                cx.code_dirs(&p).into_iter().filter(|f| crate::project::publish::any(&p, f)).collect();
            if !folders.is_empty() {
                act(format!("copies of {}'s skills", p.name), &|| {
                    crate::project::publish::withdraw(&p, &folders);
                    Ok(())
                });
            }
        }
    }
    if done.is_empty() {
        println!("nothing of Paragma's set up here");
        return Ok(());
    }
    let failed = done.iter().filter(|(_, r)| r.is_err()).count();
    for (what, r) in &done {
        match r {
            Ok(()) if preview => println!("  would take out {what}"),
            Ok(()) => println!("  {} took out {what}", style.ok("✓")),
            Err(e) => println!("  {} {what}: {}", style.bad("✗"), crate::output::error_text(e)),
        }
    }
    println!("Your memory stays in {}.", agents::short(&cx.home.root));
    if everything && !preview && failed == 0 {
        crate::upgrade::forget(&cx.home);
        println!("The program itself: {}", crate::upgrade::latest::commands().1);
    }
    if failed > 0 {
        return Err(fail(1, format!("{failed} could not be taken out")));
    }
    Ok(())
}

fn is_global(file: &Path) -> bool {
    agents::known().iter().any(|a| a.global == file)
}
