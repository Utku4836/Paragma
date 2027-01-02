//! pg setup: connect Paragma to the coding agents on this computer, for
//! every conversation (the agent's global instructions file) or for the
//! conversations in one folder (the instructions file there). Re-running
//! replaces Paragma's section; the rest of the file is kept.
//!
//! With hooks, the agent also gets from memory what the moment calls for:
//! the brief when a conversation starts, notes close to a message, what is
//! recorded about a file being changed, the known fix of an error.
//!
//! ```text
//! pg setup                          a screen to choose on, in a terminal
//! pg setup guide                    the setup steps, also shown without a terminal
//! pg setup mcp                      just the MCP commands
//! pg setup codex --global           every Codex conversation
//! pg setup claude --dir .           Claude Code conversations in this folder
//! pg setup claude --global --hooks  and Paragma's hooks
//! pg setup claude --global --no-hooks   takes the hooks out again
//! pg setup all --global             every agent found
//! pg setup --list
//! pg setup --update                  what pg set up, brought up to this version
//! ```

use super::setup_screen as screen;
use super::{Context, USAGE, fail};
use crate::agents::{self, Agent, hooks, mcp};
use crate::project::Home;
use crate::skills;
use crate::terminal;
use anyhow::Result;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

mod guide;
mod whole;

#[derive(clap::Args)]
pub struct Args {
    /// Agent: claude, codex, antigravity, opencode, or all (the ones found).
    /// For help only: guide, hooks, mcp, sync or import
    #[arg(value_name = "AGENT_OR_TOPIC")]
    agent: Option<String>,

    #[command(flatten)]
    options: Options,
}

#[derive(clap::Args, Default, PartialEq)]
struct Options {
    /// Every conversation of the agent (its global instructions file)
    #[arg(long, conflicts_with = "dir")]
    global: bool,

    /// Conversations in this folder (the instructions file there)
    #[arg(long, value_name = "FOLDER")]
    dir: Option<PathBuf>,

    /// Also Paragma's hooks: the agent runs Paragma by itself, also when it forgets to
    #[arg(long, conflicts_with = "no_hooks")]
    hooks: bool,

    /// Take Paragma's hooks out (the instructions stay)
    #[arg(long)]
    no_hooks: bool,

    /// Let the agent use pg without asking each time (Claude Code: the commands that look, note and plan; Codex: its
    /// sandbox may write to pg's memory). Only when the user wants it
    #[arg(long, conflicts_with_all = ["no_allow", "global", "dir", "hooks", "no_hooks", "mcp", "no_mcp"])]
    allow: bool,

    /// Let it ask again
    #[arg(long, conflicts_with_all = ["global", "dir", "hooks", "no_hooks", "mcp", "no_mcp"])]
    no_allow: bool,

    /// Paragma as an MCP server in the app, for every conversation (Claude Code, Claude Desktop, Codex,
    /// Antigravity, Cursor): the app starts it, gets the brief and pg's commands as tools
    #[arg(long, conflicts_with_all = ["no_mcp", "hooks", "no_hooks", "dir"])]
    mcp: bool,

    /// Take Paragma's MCP server out of the app
    #[arg(long, conflicts_with_all = ["hooks", "no_hooks", "dir"])]
    no_mcp: bool,

    /// Show what is set up: instructions, hooks and MCP servers (with --json: the settings too)
    #[arg(long)]
    list: bool,

    /// Try what is set up: each hook has to bring a trial note back, each MCP server to list its tools
    #[arg(long, conflicts_with_all = ["global", "dir", "hooks", "no_hooks", "mcp", "no_mcp", "list"])]
    check: bool,

    /// Take out what pg set up for this agent, or everything without one; your memory stays
    #[arg(long, conflicts_with_all = ["global", "dir", "hooks", "no_hooks", "mcp", "no_mcp", "list", "check"])]
    remove: bool,

    /// Only say what would be written or taken out
    #[arg(long, conflicts_with_all = ["list", "check"])]
    preview: bool,

    /// Change a setting: memory.mode=economical, or =default (all of them: pg setup settings)
    #[arg(long, value_name = "KEY=VALUE")]
    set: Vec<String>,

    /// With --list, --check or the topic settings: as JSON
    #[arg(long)]
    json: bool,

    /// Let hooks and apps run the version of pg before this one again
    #[arg(long, conflicts_with_all = ["list", "check", "update", "hooks", "no_hooks", "mcp", "no_mcp", "global", "dir"])]
    back: bool,

    /// Bring what pg set up (instructions, hooks, MCP servers) up to this version now; a new version does it by
    /// itself before its first command. Only Paragma's own lines change, never yours
    #[arg(long, conflicts_with_all = ["list", "hooks", "no_hooks", "mcp", "no_mcp", "global", "dir"])]
    update: bool,

    /// What memory gives unasked, through the hooks: normal, economical (shorter, fewer notes) or manual (nothing:
    /// the agent asks)
    #[arg(long, value_parser = ["normal", "economical", "manual"])]
    mode: Option<String>,

    /// Whether agents get your own notes when they matter, without asking: on or off
    #[arg(long, value_parser = ["on", "off"])]
    personal: Option<String>,

    /// Allow explicit local maintenance facts for this project: on, off or status (default: off)
    #[arg(long, value_parser = ["on", "off", "status"])]
    local_facts: Option<String>,

    /// List what an agent's instructions or memory file already says and the project does not (CLAUDE.md,
    /// AGENTS.md, a memory folder, or "-" for text pasted on stdin), for the agent to sort and keep
    #[arg(long, value_name = "FILE", num_args = 0..=1, default_missing_value = "")]
    import: Option<String>,
}

pub(super) fn show_guide(a: &Args) -> Result<bool> {
    let plain = a.options == Options::default();
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let topic = match a.agent.as_deref() {
        None if plain && !terminal => "guide",
        Some(id) => id,
        _ => return Ok(false),
    };
    let Some(text) = guide::topic(topic) else {
        return Ok(false);
    };
    if !plain {
        return Err(fail(USAGE, format!("pg setup {topic} only shows help. Run it without setup options.")));
    }
    println!("{text}");
    if topic == "guide" {
        list(&Style::new());
    }
    Ok(true)
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    let Args { agent, options: mut a } = a;
    if let Some(mode) = a.local_facts.take() {
        if agent.is_some() || a != Options::default() {
            return Err(fail(USAGE, "run pg setup --local-facts separately"));
        }
        println!("{}", super::doctor::configure_facts(cx.need_project()?, &mode)?);
        return Ok(());
    }
    if let Some(on) = a.personal.take() {
        if agent.is_some() || a != Options::default() {
            return Err(fail(USAGE, "run pg setup --personal separately"));
        }
        crate::settings::Settings::edit(&cx.home, |s| s.personal = on == "on")?;
        println!(
            "ok {on}: {}",
            if on == "on" {
                "agents get your own notes when they matter, in every project (those under Private never)"
            } else {
                "agents get your own notes only when they ask (pg find --user)"
            }
        );
        return Ok(());
    }
    if let Some(mode) = a.mode.take() {
        if agent.is_some() || a != Options::default() {
            return Err(fail(USAGE, "run pg setup --mode separately"));
        }
        crate::settings::Settings::edit(&cx.home, |s| s.mode = mode.clone())?;
        println!(
            "ok {mode}: {}",
            match mode.as_str() {
                "manual" => "hooks give nothing unasked; the agent asks with pg open and pg find",
                "economical" => "hooks give a shorter brief and one note at a time",
                _ => "hooks give the brief, notes close to a message, what is recorded about a file and known fixes",
            }
        );
        return Ok(());
    }
    if let Some(from) = &a.import {
        return super::import::run(cx, from);
    }
    let style = Style::new();
    if !a.set.is_empty() {
        let sets = std::mem::take(&mut a.set);
        if agent.is_some() || a != Options::default() {
            return Err(fail(USAGE, "run pg setup --set separately"));
        }
        return whole::set(&cx.home, &sets);
    }
    if agent.as_deref() == Some("settings") {
        if a.json {
            println!("{}", serde_json::to_string_pretty(&whole::settings_json(&cx.home))?);
        } else {
            print!("{}", whole::settings_text(&cx.home, &style));
        }
        return Ok(());
    }
    if a.back {
        let now = crate::program::back()?;
        println!("ok hooks and apps run pg {now} again; the next version you install takes its place");
        return Ok(());
    }
    if a.check || a.remove {
        let known = |id: &str| id == "all" || agents::find(id).is_some() || mcp::find(id).is_some();
        if let Some(id) = agent.as_deref().filter(|id| !known(id)) {
            return Err(fail(USAGE, format!("unknown agent {id:?} (pg setup --list names them)")));
        }
        return if a.check {
            whole::check(cx, &style, agent.as_deref(), a.json)
        } else {
            whole::remove(cx, &style, agent.as_deref(), a.preview)
        };
    }
    if a.list && a.json {
        println!("{}", serde_json::to_string_pretty(&whole::state(&cx.home))?);
        return Ok(());
    }
    if a.json {
        return Err(fail(USAGE, "--json goes with --list, --check or pg setup settings"));
    }
    if a.list {
        list(&style);
        return Ok(());
    }
    if a.update {
        update(cx, &style);
        return Ok(());
    }
    let Some(id) = &agent else {
        if a != Options::default() {
            return Err(fail(USAGE, "choose an agent first (pg setup guide)"));
        }
        if screen::run(cx, &style)? {
            return Ok(());
        }
        println!("{}", guide::OVERVIEW);
        list(&style);
        return Ok(());
    };
    if a.allow || a.no_allow {
        return allow_setup(&cx.home, &style, id, a.allow, a.preview);
    }
    if a.mcp || a.no_mcp {
        if a.preview {
            let all = mcp::clients().into_iter().filter(|c| c.id == id || (id == "all" && c.installed));
            for c in all {
                let what = if a.mcp { "add Paragma's MCP server to" } else { "take Paragma's MCP server out of" };
                println!("  would {what} {} ({})", c.name, c.files.first().map_or(String::new(), |f| agents::short(f)));
            }
            return Ok(());
        }
        return mcp_setup(&cx.home, &style, id, a.mcp);
    }
    let chosen: Vec<Agent> = if id == "all" {
        agents::known().into_iter().filter(|x| x.installed).collect()
    } else {
        let names: Vec<&str> = agents::known().iter().map(|x| x.id).collect();
        vec![agents::find(id).ok_or_else(|| {
            fail(USAGE, format!("unknown agent {id:?} (agents: {}, all). See pg setup guide", names.join(", ")))
        })?]
    };
    if let Some(dir) = a.dir.as_ref().filter(|d| !cx.cwd.join(d).is_dir()) {
        return Err(fail(USAGE, format!("no folder {}: nothing was written", dir.display())));
    }
    let folder = match (&a.dir, a.global) {
        (Some(d), false) => Some(std::path::absolute(d)?),
        (None, true) => None,
        _ => {
            return Err(fail(
                USAGE,
                "say where: --global (every conversation) or --dir <folder> (conversations there)",
            ));
        }
    };
    for agent in &chosen {
        if a.no_hooks {
            let path = hooks::file(agent.id, folder.as_deref());
            if a.preview {
                println!("  would take Paragma's hooks out of {}", agents::short(&path));
                continue;
            }
            let what = match hooks::remove(&path)? {
                hooks::Change::Written => "hooks taken out",
                hooks::Change::Unchanged => "no hooks of Paragma there",
            };
            println!(
                "  {} {:<12} {}  {}",
                style.ok("✓"),
                agent.name,
                style.dim(&agents::short(&path)),
                style.dim(what)
            );
            continue;
        }
        let path = match &folder {
            Some(f) => f.join(agent.folder_file),
            None => agent.global.clone(),
        };
        let with_hooks = a.hooks.then(|| hooks::file(agent.id, folder.as_deref()));
        if a.preview {
            println!("  would write Paragma's section into {} (your lines stay)", agents::short(&path));
            if let Some(f) = &with_hooks {
                println!("  would add Paragma's hooks to {} (yours stay)", agents::short(f));
            }
            continue;
        }
        for line in connect(&cx.home, &style, agent, &path, with_hooks.as_deref())? {
            println!("{line}");
        }
    }
    Ok(())
}

/// Lets an agent use pg without asking, or lets it ask again.
fn allow_setup(home: &Home, style: &Style, id: &str, on: bool, preview: bool) -> Result<()> {
    use crate::agents::allow;
    if !allow::AGENTS.contains(&id) {
        return Err(fail(
            USAGE,
            format!(
                "--allow is for {}; OpenCode does not ask, and the others have no such setting pg knows",
                allow::AGENTS.join(" and ")
            ),
        ));
    }
    let path = allow::file(id);
    let what = if on { allow::says(id, &home.root) } else { "it asks again".to_string() };
    if preview {
        println!("  would change {}: {what}", agents::short(&path));
        return Ok(());
    }
    let change = if on { allow::set(id, &path, &home.root)? } else { allow::remove(id, &path, &home.root)? };
    let unchanged = if change == hooks::Change::Unchanged { " (it was so already)" } else { "" };
    println!("  {} {what}{unchanged}  {}", style.ok("✓"), style.dim(&agents::short(&path)));
    if on {
        println!("  New conversations have it. Back: pg setup {id} --no-allow");
    }
    Ok(())
}

/// Puts Paragma's MCP server into an app (or all found), or takes it out.
fn mcp_setup(home: &Home, style: &Style, id: &str, add: bool) -> Result<()> {
    let clients: Vec<mcp::Client> = if id == "all" {
        mcp::clients().into_iter().filter(|c| c.installed).collect()
    } else {
        let names: Vec<&str> = mcp::clients().iter().map(|c| c.id).collect();
        vec![mcp::find(id).ok_or_else(|| fail(USAGE, format!("no MCP app {id:?} (apps: {}, all)", names.join(", "))))?]
    };
    for c in &clients {
        println!("{}", mcp_connect(home, style, c, add)?);
    }
    Ok(())
}

/// Adds or takes out Paragma's MCP server in one app; the line saying how.
pub(super) fn mcp_connect(home: &Home, style: &Style, c: &mcp::Client, add: bool) -> Result<String> {
    let change = if add { mcp::install(c, &crate::program::to_run()?)? } else { mcp::remove(c)? };
    if add {
        crate::upgrade::remember_mcp(home, c.id);
    }
    let what = match (add, change) {
        (true, hooks::Change::Written) => "MCP server added",
        (true, hooks::Change::Unchanged) => "MCP server already up to date",
        (false, hooks::Change::Written) => "MCP server taken out",
        (false, hooks::Change::Unchanged) => "no MCP server of Paragma there",
    };
    let place = match &c.cli {
        Some(cli) => format!("{} mcp, every conversation", cli.file_stem().unwrap_or_default().to_string_lossy()),
        None => c.files.iter().map(|f| agents::short(f)).collect::<Vec<_>>().join(", "),
    };
    Ok(format!("  {} {:<14} {}  {}", style.ok("✓"), c.name, style.dim(&place), style.dim(what)))
}

/// Writes the section for an agent into `path`, and its hooks into
/// `hooks_file` when given; the lines saying how it went.
pub(super) fn connect(
    home: &Home,
    style: &Style,
    agent: &Agent,
    path: &Path,
    hooks_file: Option<&Path>,
) -> Result<Vec<String>> {
    if let Some(file) = hooks_file {
        hooks::check(file)?;
    }
    let what = match skills::install(path)? {
        skills::Written::Unchanged => "already up to date".to_string(),
        skills::Written::Written { kept: 0 } => "written".to_string(),
        skills::Written::Written { kept } => {
            format!("written; {} you wrote inside it kept below it", crate::output::count(kept as i64, "line"))
        }
    };
    crate::upgrade::remember_setup(home, path);
    let line = |p: &Path, what: &str| {
        format!("  {} {:<12} {}  {}", style.ok("✓"), agent.name, style.dim(&agents::short(p)), style.dim(what))
    };
    let mut lines = vec![line(path, &what)];
    if let Some(file) = hooks_file {
        let exe = crate::program::to_run()?;
        let what = match hooks::install(agent.id, file, &exe)? {
            hooks::Change::Written => "hooks written",
            hooks::Change::Unchanged => "hooks already up to date",
        };
        crate::upgrade::remember_hooks(home, agent.id, file);
        lines.push(line(file, what));
    }
    Ok(lines)
}

/// pg setup --update: what pg set up, brought up to this version, one line
/// each.
fn update(cx: &Context, style: &Style) {
    let done = crate::upgrade::update(&cx.home);
    if done.is_empty() {
        println!("nothing of Paragma's set up here yet: pg setup");
        return;
    }
    for d in done {
        let (mark, what) = match d.outcome {
            crate::upgrade::Outcome::Unchanged => (style.ok("✓"), "up to date".to_string()),
            crate::upgrade::Outcome::Written { kept: 0 } => (style.ok("✓"), "updated".to_string()),
            crate::upgrade::Outcome::Written { kept } => (
                style.ok("✓"),
                format!("updated; {} you wrote inside it kept below it", crate::output::count(kept as i64, "line")),
            ),
            crate::upgrade::Outcome::Failed(e) => (style.bad("✗"), e),
        };
        println!("  {mark} {:<13} {}  {}", d.what, style.dim(&d.place), style.dim(&what));
    }
}

fn list(style: &Style) {
    for c in mcp::clients().iter().filter(|c| c.installed) {
        let state = if mcp::installed(c) { style.ok("MCP server set up") } else { "no MCP server".to_string() };
        println!("  {} {:<14} {:<15} {}", style.accent("●"), c.name, c.id, state);
    }
    for agent in agents::known() {
        let mark = if agent.installed { style.accent("●") } else { style.dim("○") };
        let state = if skills::installed(&agent.global) {
            style.ok("set up")
        } else if agent.installed {
            "not set up".to_string()
        } else {
            style.dim("not found")
        };
        let hook_status = if hooks::AGENTS.contains(&agent.id) {
            if hooks::installed(&hooks::file(agent.id, None)) {
                "  · global hooks found; verify in client"
            } else {
                "  · global hooks not detected"
            }
        } else {
            ""
        };
        println!(
            "  {mark} {:<12} {:<11} {}  {}{}",
            agent.name,
            agent.id,
            style.dim(&format!("global: {}  folder: {}", agents::short(&agent.global), agent.folder_file)),
            state,
            style.dim(hook_status)
        );
    }
}

/// Paragma's colours, when writing to a terminal (and NO_COLOR is not set).
pub struct Style {
    on: bool,
}

impl Style {
    pub(super) fn new() -> Style {
        let on =
            std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() && terminal::enable_colours();
        Style { on }
    }

    /// No colours (tests).
    #[cfg(test)]
    pub(super) fn plain() -> Style {
        Style { on: false }
    }

    pub(super) fn paint(&self, code: &str, s: &str) -> String {
        if self.on { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
    }

    /// Violet, the colour of Paragma.
    pub(super) fn accent(&self, s: &str) -> String {
        self.paint("1;38;2;139;92;246", s)
    }

    /// The darker violet of the banner's shadow.
    pub(super) fn shadow(&self, s: &str) -> String {
        self.paint("38;2;76;52;140", s)
    }

    pub(super) fn ok(&self, s: &str) -> String {
        self.paint("38;2;120;200;140", s)
    }

    pub(super) fn bad(&self, s: &str) -> String {
        self.paint("38;2;230;100;100", s)
    }

    pub(super) fn dim(&self, s: &str) -> String {
        self.paint("38;2;130;130;130", s)
    }

    pub(super) fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
}
