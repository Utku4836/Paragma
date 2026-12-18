//! pg setup: connect Paragma to the coding agents on this computer, for
//! every conversation (the agent's global instructions file) or for the
//! conversations in one folder (the instructions file there). Re-running
//! replaces Paragma's section; the rest of the file is kept.
//!
//! With hooks (Claude Code and Codex), the agent also runs Paragma by
//! itself: the brief when a conversation starts and the known fix or
//! local skill when a relevant test fails. Handoffs remain explicit.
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

#[derive(clap::Args)]
pub struct Args {
    /// Agent: claude, codex, antigravity, opencode, or all (the ones found).
    /// For help only: guide, hooks, mcp, autonomy, sync or import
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

    /// Also Paragma's hooks (Claude Code and Codex): the agent runs Paragma by itself, also when it forgets to
    #[arg(long, conflicts_with = "no_hooks")]
    hooks: bool,

    /// Take Paragma's hooks out (the instructions stay)
    #[arg(long)]
    no_hooks: bool,

    /// Paragma as an MCP server in the app, for every conversation (Claude Code, Claude Desktop, Codex,
    /// Antigravity, Cursor): the app starts it, gets the brief and pg's commands as tools
    #[arg(long, conflicts_with_all = ["no_mcp", "hooks", "no_hooks", "dir"])]
    mcp: bool,

    /// Take Paragma's MCP server out of the app
    #[arg(long, conflicts_with_all = ["hooks", "no_hooks", "dir"])]
    no_mcp: bool,

    /// Show global instructions, hook configuration and local MCP registrations
    #[arg(long)]
    list: bool,

    /// Bring what pg set up (instructions, hooks, MCP servers) up to this version now; a new version does it by
    /// itself before its first command. Only Paragma's own lines change, never yours
    #[arg(long, conflicts_with_all = ["list", "hooks", "no_hooks", "mcp", "no_mcp", "global", "dir"])]
    update: bool,

    /// Allow explicit local maintenance facts for this project: on, off or status (default: off)
    #[arg(long, value_parser = ["on", "off", "status"])]
    local_facts: Option<String>,

    /// The autonomous mode: on, off, dry (decides and logs, changes nothing) or status
    #[arg(long, value_name = "MODE")]
    autonomy: Option<String>,

    /// The decision model's key ("-" reads it from stdin; "" takes it out): kept on this computer only
    #[arg(long, value_name = "KEY", allow_hyphen_values = true)]
    autonomy_key: Option<String>,

    /// The decision model's provider: gemini or openrouter
    #[arg(long, value_name = "NAME")]
    provider: Option<String>,

    /// Decision model: auto to rediscover the latest accessible model, or pin an ID
    #[arg(long, value_name = "ID|auto")]
    model: Option<String>,

    /// Model data: writes, code, all or none. The legacy conversations value is accepted but inactive.
    #[arg(long, value_name = "SOURCES")]
    allow: Vec<String>,

    /// Turn a kind of work of the autonomous mode off (sort, scan, listen, context, code, tidy)
    #[arg(long, value_name = "KIND")]
    job_off: Vec<String>,

    /// Turn a kind of work of the autonomous mode back on
    #[arg(long, value_name = "KIND")]
    job_on: Vec<String>,

    /// With --autonomy on|off: for this project only
    #[arg(long, requires = "autonomy")]
    this_project: bool,

    /// Layered orchestration: on (a separate review pass on the chosen provider before application), or off
    #[arg(long, value_name = "ON|OFF")]
    orchestration: Option<String>,

    /// The commits of the linked code also as lines in the project's changes.log: on or off
    #[arg(long, value_name = "ON|OFF")]
    commits_file: Option<String>,

    /// Most tokens the autonomous mode sends to the model a day, in a project (off: no cap)
    #[arg(long, value_name = "N|OFF")]
    token_cap: Option<String>,

    /// Bring in what an agent's instructions or memory file already says (CLAUDE.md, AGENTS.md, a memory
    /// folder, or "-" for text pasted on stdin): the model sorts each line, you confirm
    #[arg(long, value_name = "FILE", num_args = 0..=1, default_missing_value = "")]
    import: Option<String>,

    /// With --import: take what the model is sure of without asking
    #[arg(long, requires = "import")]
    yes: bool,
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
    if a.autonomy.is_some()
        || a.autonomy_key.is_some()
        || a.provider.is_some()
        || a.model.is_some()
        || !a.allow.is_empty()
        || !a.job_off.is_empty()
        || !a.job_on.is_empty()
        || a.orchestration.is_some()
        || a.commits_file.is_some()
        || a.token_cap.is_some()
    {
        return super::autonomy::run(
            cx,
            super::autonomy::Change {
                mode: a.autonomy.as_deref(),
                key: a.autonomy_key.as_deref(),
                provider: a.provider.as_deref(),
                model: a.model.as_deref(),
                allow: &a.allow,
                job_off: &a.job_off,
                job_on: &a.job_on,
                this_project: a.this_project,
                orchestration: a.orchestration.as_deref(),
                commits_file: a.commits_file.as_deref(),
                token_cap: a.token_cap.as_deref(),
            },
        );
    }
    if let Some(from) = &a.import {
        return super::import::run(cx, from, a.yes);
    }
    skills::write_copies(&cx.home)?;
    let style = Style::new();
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
    if a.mcp || a.no_mcp {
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
    if a.hooks || a.no_hooks {
        let without: Vec<&str> = chosen.iter().filter(|x| !hooks::AGENTS.contains(&x.id)).map(|x| x.name).collect();
        if id != "all" && !without.is_empty() {
            return Err(fail(USAGE, format!("hooks are for Claude Code and Codex only, for now (not {})", without[0])));
        }
    }
    for agent in chosen.iter().filter(|x| !(a.hooks || a.no_hooks) || hooks::AGENTS.contains(&x.id)) {
        if a.no_hooks {
            let path = hooks::file(agent.id, folder.as_deref());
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
        for line in connect(&cx.home, &style, agent, &path, with_hooks.as_deref())? {
            println!("{line}");
        }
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
    let change = if add { mcp::install(c, &std::env::current_exe()?)? } else { mcp::remove(c)? };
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
        let exe = std::env::current_exe()?;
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
    #[cfg(all(test, paragma_local))]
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
