//! The screen of `pg setup` in a terminal: choose instructions, hooks or
//! MCP, then an agent (with hooks: Claude Code or Codex; with MCP: the apps
//! that start MCP servers), then where Paragma goes (every conversation,
//! one conversation's folder, this folder; MCP: every conversation), then
//! confirm. Arrow keys move, Enter goes on, Esc goes back.

use super::Context;
use super::screen::{banner, draw, fit, row};
use super::setup::{Style, connect, mcp_connect};
use crate::agents::{self, Agent, Conversation, hooks, mcp};
use crate::output;
use crate::terminal::{self, Key};
use anyhow::Result;
use std::path::PathBuf;

/// The choices on the scope screen, in order.
const SCOPES: [&str; 4] = ["Every conversation", "One conversation", "This folder", "Back"];

/// The choices on the first screen: (name, what it does).
const MODES: [(&str, &str); 4] = [
    ("Instructions", "a short section in the agent's instructions file; the agent calls pg when it needs it"),
    (
        "Hooks",
        "the same, and the agent runs Paragma by itself: the brief, known fixes, the handoff, also when it forgets to",
    ),
    (
        "MCP",
        "the app starts Paragma as a server: the brief at the start, pg's commands as tools; for apps without a shell or hooks",
    ),
    ("Local facts", "allow local counts from chosen Claude/Codex exports for this project's maintenance"),
];

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Mode,
    Agents,
    Scope,
    Conversations,
    LocalFacts,
    Confirm,
}

struct Setup<'a> {
    home: &'a crate::project::Home,
    style: &'a Style,
    cwd: PathBuf,
    project: Option<&'a crate::project::Project>,
    /// The agents listed: the ones found, and with hooks only those that have them.
    agents: Vec<Agent>,
    /// Hooks chosen on the first screen.
    hooks: bool,
    /// MCP chosen on the first screen: the apps are listed instead.
    mcp: bool,
    clients: Vec<mcp::Client>,
    screen: Screen,
    /// The highlighted row of the current list.
    cur: usize,
    /// The first conversation shown, when they do not all fit.
    top: usize,
    agent: usize,
    conversations: Vec<Conversation>,
    /// Typed on the conversations screen: only those matching are listed.
    search: String,
    target: PathBuf,
    /// Where, for people: "every conversation", "~/code/app".
    place: String,
    /// The screen Esc on the confirm screen goes back to.
    back: Screen,
    message: Option<String>,
    /// What was set up, said again after the screen closes.
    done: Vec<String>,
    /// Codex hooks were set up: they wait to be trusted in Codex.
    trust_codex: bool,
    quit: bool,
}

/// Runs the screen; false when the terminal cannot read keys one at a time.
pub fn run(cx: &Context, style: &Style) -> Result<bool> {
    let mut s = Setup {
        home: &cx.home,
        style,
        cwd: cx.cwd.clone(),
        project: cx.project.as_ref(),
        agents: Vec::new(),
        hooks: false,
        mcp: false,
        clients: Vec::new(),
        screen: Screen::Mode,
        cur: 0,
        top: 0,
        agent: 0,
        conversations: Vec::new(),
        search: String::new(),
        target: PathBuf::new(),
        place: String::new(),
        back: Screen::Agents,
        message: None,
        done: Vec::new(),
        trust_codex: false,
        quit: false,
    };
    {
        let Some(_raw) = terminal::Raw::start() else { return Ok(false) };
        print!("\x1b[?1049h"); // a screen of its own, the terminal's text comes back after
        let result = (|| -> Result<()> {
            while !s.quit {
                draw(&s.view())?;
                let Some(keys) = terminal::keys() else { break };
                for k in keys {
                    s.key(k)?;
                }
            }
            Ok(())
        })();
        print!("\x1b[?1049l");
        result?;
    }
    s.summary();
    Ok(true)
}

impl Setup<'_> {
    fn size(&self) -> (usize, usize) {
        terminal::size().unwrap_or((100, 30))
    }

    fn banner(&self, out: &mut String, width: usize) {
        let under = format!("memory for coding agents · v{}", env!("CARGO_PKG_VERSION"));
        banner(out, width, self.style, &under);
    }

    /// One row of a list: highlighted when chosen.
    fn row(&self, out: &mut String, chosen: bool, text: &str) {
        row(out, self.style, chosen, text);
    }

    fn view(&mut self) -> String {
        let (width, height) = self.size();
        let st = self.style;
        let mut out = String::new();
        self.banner(&mut out, width);
        let hint = match self.screen {
            Screen::Mode => {
                out.push_str(&format!("  {}\n\n", st.bold("How should agents use Paragma?")));
                for (i, (name, about)) in MODES.iter().enumerate() {
                    let line = format!("{} {}", fit(name, 14), st.dim(about));
                    self.row(&mut out, i == self.cur, &line);
                }
                "↑↓ move   enter choose   q quit"
            }
            Screen::LocalFacts => {
                if let Some(p) = self.project {
                    out.push_str(&format!(
                        "  {}\n\n",
                        st.bold(&format!("Allow local maintenance facts in {}?", p.name))
                    ));
                    out.push_str("  Only transcript or memory exports you name with --facts-from.\n");
                    out.push_str("  Counts only. No model, no automatic collection, no imported text.\n");
                    "y allow   n turn off   esc back"
                } else {
                    out.push_str("  First link this folder with pg open <project>.\n");
                    "esc back"
                }
            }
            Screen::Agents if self.mcp => {
                out.push_str(&format!("  {}\n\n", st.bold("Paragma as an MCP server, in an app")));
                if self.clients.is_empty() {
                    out.push_str(&format!(
                        "  {}\n",
                        st.dim("No app that starts MCP servers was found (Claude Code, Claude Desktop, Codex, Antigravity, Cursor).")
                    ));
                }
                for (i, c) in self.clients.iter().enumerate() {
                    let state =
                        if mcp::installed(c) { format!("  {}", st.ok("✓ MCP server")) } else { String::new() };
                    self.row(&mut out, i == self.cur, &format!("{}{state}", fit(c.name, 16)));
                }
                out.push_str(&format!(
                    "\n  {} {}\n",
                    st.accent("◆"),
                    st.dim("An MCP server is for every conversation of the app.")
                ));
                "↑↓ move   enter choose   esc back   q quit"
            }
            Screen::Confirm if self.mcp => {
                let c = &self.clients[self.agent];
                let set = mcp::installed(c);
                let title = if set {
                    format!("{} has Paragma's MCP server: update it?", c.name)
                } else {
                    format!("Add Paragma's MCP server to {}?", c.name)
                };
                out.push_str(&format!("  {}\n\n", st.bold(&title)));
                let place = match &c.cli {
                    Some(cli) => format!(
                        "with {} mcp add, for every conversation",
                        cli.file_stem().unwrap_or_default().to_string_lossy()
                    ),
                    None => c.files.iter().map(|f| agents::short(f)).collect::<Vec<_>>().join(", "),
                };
                out.push_str(&format!("  {} {}\n", st.dim("Where:"), place));
                out.push_str(&format!(
                    "  {}\n",
                    st.dim(
                        "At the start of a conversation the app gets the project's brief; pg's commands are its tools."
                    )
                ));
                if mcp::hooks_give_the_brief(c.id, &self.cwd) {
                    out.push_str(&format!(
                        "  {} {}\n",
                        st.accent("◆"),
                        st.dim("Paragma's hooks already give the brief here: the server will not say it again.")
                    ));
                }
                out.push_str(&format!("  {}\n", st.dim("Every other server and setting stays as it is.")));
                if set { "enter / y update   r take it out   esc / n back" } else { "enter / y add   esc / n back" }
            }
            Screen::Agents => {
                let title =
                    if self.hooks { "Connect Paragma to an agent, with hooks" } else { "Connect Paragma to an agent" };
                out.push_str(&format!("  {}\n\n", st.bold(title)));
                if self.agents.is_empty() {
                    let none = if self.hooks {
                        "Neither Claude Code nor Codex was found on this computer."
                    } else {
                        "No agent found on this computer (Claude Code, Codex, Antigravity, OpenCode)."
                    };
                    out.push_str(&format!("  {}\n", st.dim(none)));
                }
                for (i, a) in self.agents.iter().enumerate() {
                    let state = if self.hooks && hooks::installed(&hooks::file(a.id, None)) {
                        format!("  {}", st.ok("✓ hooks, every conversation"))
                    } else if !self.hooks && crate::skills::installed(&a.global) {
                        format!("  {}", st.ok("✓ every conversation"))
                    } else {
                        String::new()
                    };
                    let apps = fit(&a.apps.join(" · "), 16);
                    let line = format!("{} {}{state}", fit(a.name, 13), st.dim(&apps));
                    self.row(&mut out, i == self.cur, &line);
                }
                if self.hooks {
                    out.push_str(&format!(
                        "\n  {} {}\n",
                        st.accent("◆"),
                        st.dim("Hooks work with Claude Code and Codex only, for now.")
                    ));
                }
                "↑↓ move   enter choose   esc back   q quit"
            }
            Screen::Scope => {
                let a = &self.agents[self.agent];
                out.push_str(&format!("  {}  {}\n\n", st.bold(a.name), st.dim("where should Paragma be read?")));
                let global = if self.hooks {
                    format!("{} + {}", agents::short(&a.global), agents::short(&hooks::file(a.id, None)))
                } else {
                    agents::short(&a.global)
                };
                let about = [
                    global,
                    format!("pick one; Paragma goes into its folder ({})", a.folder_file),
                    agents::short(&self.cwd.join(a.folder_file)),
                    String::new(),
                ];
                for (i, (name, about)) in SCOPES.iter().zip(&about).enumerate() {
                    let line = format!("{} {}", fit(name, 20), st.dim(about));
                    self.row(&mut out, i == self.cur, &line);
                }
                "↑↓ move   enter choose   esc back"
            }
            Screen::Conversations => {
                let a = &self.agents[self.agent];
                out.push_str(&format!(
                    "  {}  {}\n",
                    st.bold(a.name),
                    st.dim("pick a conversation: Paragma goes into its folder, for every conversation there")
                ));
                out.push_str(&format!(
                    "  {} {}{}\n\n",
                    st.accent("⌕"),
                    self.search,
                    if self.search.is_empty() { st.dim("type to search") } else { st.accent("▏") }
                ));
                let shown = self.matching();
                if shown.is_empty() {
                    let none = if self.conversations.is_empty() { "No conversations found." } else { "None match." };
                    out.push_str(&format!("  {}\n", st.dim(none)));
                }
                let rows = height.saturating_sub(19).max(4);
                if self.cur < self.top {
                    self.top = self.cur;
                }
                if self.cur >= self.top + rows {
                    self.top = self.cur + 1 - rows;
                }
                let title_w = 40.min(width.saturating_sub(40)).max(16);
                let when_w = 12;
                let folder_w = width.saturating_sub(title_w + when_w + 12).max(12);
                let now = output::now();
                for (row, &i) in shown.iter().enumerate().skip(self.top).take(rows) {
                    let c = &self.conversations[i];
                    let set = if self.hooks {
                        hooks::installed(&hooks::file(a.id, Some(&c.folder)))
                    } else {
                        crate::skills::installed(&c.folder.join(a.folder_file))
                    };
                    let mark = if set { st.ok("✓") } else { " ".into() };
                    let line = format!(
                        "{} {mark} {} {}",
                        fit(&c.title, title_w),
                        st.dim(&fit(&agents::short(&c.folder), folder_w)),
                        st.dim(&fit(&output::ago(c.updated, now), when_w))
                    );
                    self.row(&mut out, row == self.cur, &line);
                }
                if shown.len() > rows {
                    out.push_str(&format!("\n  {}\n", st.dim(&format!("{} of {}", self.cur + 1, shown.len()))));
                }
                "↑↓ move   enter choose   type to search   esc back"
            }
            Screen::Confirm => {
                let a = &self.agents[self.agent];
                let with = if self.hooks { ", with hooks" } else { "" };
                out.push_str(&format!(
                    "  {}\n\n",
                    st.bold(&format!("Set up Paragma for {} in {}{with}?", a.name, self.place))
                ));
                out.push_str(&format!(
                    "  {} {}\n",
                    st.dim("Adds a \"Memory (Paragma)\" section to"),
                    agents::short(&self.target)
                ));
                if let Some(file) = self.hooks_file() {
                    out.push_str(&format!("  {} {}\n", st.dim("Adds Paragma's hooks to"), agents::short(&file)));
                    out.push_str(&format!(
                        "  {}\n",
                        st.dim("At the start: the project's brief. A test fails: the fix memory has. Work left without a handoff: one reminder.")
                    ));
                }
                out.push_str(&format!(
                    "  {}\n",
                    st.dim("The rest of each file stays as it is; running setup again only updates Paragma's part.")
                ));
                if self.hooks && a.id == "codex" {
                    out.push_str(&format!(
                        "  {} {}\n",
                        st.accent("◆"),
                        st.dim("Codex runs new hooks once you trust them: in Codex, type /hooks.")
                    ));
                }
                "enter / y set up   esc / n back"
            }
        };
        if let Some(m) = &self.message {
            out.push_str(&format!("\n  {m}\n"));
        }
        out.push_str(&format!("\n  {}\n", st.dim(hint)));
        out
    }

    /// The conversations the search matches, as indexes.
    fn matching(&self) -> Vec<usize> {
        let words: Vec<String> = self.search.to_lowercase().split_whitespace().map(str::to_string).collect();
        (0..self.conversations.len())
            .filter(|&i| {
                let c = &self.conversations[i];
                let text = format!("{} {}", c.title, c.folder.to_string_lossy()).to_lowercase();
                words.iter().all(|w| text.contains(w.as_str()))
            })
            .collect()
    }

    fn rows(&self) -> usize {
        match self.screen {
            Screen::Mode => MODES.len(),
            Screen::Agents if self.mcp => self.clients.len(),
            Screen::Agents => self.agents.len(),
            Screen::Scope => SCOPES.len(),
            Screen::Conversations => self.matching().len(),
            Screen::Confirm | Screen::LocalFacts => 0,
        }
    }

    fn go(&mut self, screen: Screen, cur: usize) {
        self.screen = screen;
        self.cur = cur;
        self.top = 0;
    }

    fn key(&mut self, k: Key) -> Result<()> {
        if k == Key::Quit {
            self.quit = true;
            return Ok(());
        }
        let searching = self.screen == Screen::Conversations;
        let n = self.rows();
        match k {
            Key::Up => {
                self.cur = self.cur.saturating_sub(1);
                return Ok(());
            }
            Key::Down => {
                self.cur = (self.cur + 1).min(n.saturating_sub(1));
                return Ok(());
            }
            Key::Char('k') if !searching => return self.key(Key::Up),
            Key::Char('j') if !searching => return self.key(Key::Down),
            _ => {}
        }
        let back = matches!(k, Key::Esc | Key::Left | Key::Backspace) || (k == Key::Char('q') && !searching);
        let enter = matches!(k, Key::Enter | Key::Right);
        match self.screen {
            Screen::Mode => {
                if matches!(k, Key::Esc | Key::Char('q')) {
                    self.quit = true;
                } else if enter && self.cur == 3 {
                    self.message = None;
                    self.go(Screen::LocalFacts, 0);
                } else if enter && self.cur == 2 {
                    self.mcp = true;
                    self.hooks = false;
                    self.clients = mcp::clients().into_iter().filter(|c| c.installed).collect();
                    self.message = None;
                    self.go(Screen::Agents, 0);
                } else if enter {
                    self.mcp = false;
                    self.hooks = self.cur == 1;
                    let hooks = self.hooks;
                    self.agents = agents::known()
                        .into_iter()
                        .filter(|a| a.installed && (!hooks || hooks::AGENTS.contains(&a.id)))
                        .collect();
                    self.message = None;
                    self.go(Screen::Agents, 0);
                }
            }
            Screen::Agents => {
                if k == Key::Char('q') {
                    self.quit = true;
                } else if back {
                    let mode = if self.mcp { 2 } else { usize::from(self.hooks) };
                    self.message = None;
                    self.go(Screen::Mode, mode);
                } else if enter && n > 0 && self.mcp {
                    self.agent = self.cur;
                    self.message = None;
                    self.back = Screen::Agents;
                    self.go(Screen::Confirm, 0);
                } else if enter && n > 0 {
                    self.agent = self.cur;
                    self.message = None;
                    self.go(Screen::Scope, 0);
                }
            }
            Screen::Scope => {
                let a = &self.agents[self.agent];
                let (global, folder_file) = (a.global.clone(), a.folder_file);
                match (back, enter, self.cur) {
                    (true, ..) | (_, true, 3) => self.go(Screen::Agents, self.agent),
                    (_, true, 0) => {
                        self.target = global;
                        self.place = "every conversation".into();
                        self.back = Screen::Scope;
                        self.go(Screen::Confirm, 0);
                    }
                    (_, true, 1) => {
                        draw(&format!("{}\n  {}", self.view(), self.style.dim("reading conversations…")))?;
                        self.conversations = self.agents[self.agent].conversations();
                        self.search.clear();
                        self.go(Screen::Conversations, 0);
                    }
                    (_, true, 2) => {
                        self.target = self.cwd.join(folder_file);
                        self.place = agents::short(&self.cwd);
                        self.back = Screen::Scope;
                        self.go(Screen::Confirm, 0);
                    }
                    _ => {}
                }
            }
            Screen::LocalFacts => {
                if back {
                    self.go(Screen::Mode, 3);
                } else if let Some(project) = self.project
                    && let Key::Char(choice @ ('y' | 'Y' | 'n' | 'N')) = k
                {
                    let mode = if choice.eq_ignore_ascii_case(&'y') { "on" } else { "off" };
                    let line = super::doctor::configure_facts(project, mode)?;
                    self.done.push(line.clone());
                    self.message = Some(line);
                    self.go(Screen::Mode, 3);
                }
            }
            Screen::Conversations => match k {
                Key::Esc if !self.search.is_empty() => self.search_changed(String::new()),
                Key::Backspace if !self.search.is_empty() => {
                    let mut s = self.search.clone();
                    s.pop();
                    self.search_changed(s);
                }
                Key::Space => self.search_changed(format!("{} ", self.search)),
                Key::Char(c) if !c.is_control() => self.search_changed(format!("{}{c}", self.search)),
                _ if back => self.go(Screen::Scope, 1),
                _ if enter && n > 0 => {
                    let c = &self.conversations[self.matching()[self.cur]];
                    let a = &self.agents[self.agent];
                    self.target = c.folder.join(a.folder_file);
                    self.place = agents::short(&c.folder);
                    self.back = Screen::Conversations;
                    self.screen = Screen::Confirm;
                }
                _ => {}
            },
            Screen::Confirm if self.mcp => {
                if enter || k == Key::Char('y') || k == Key::Char('Y') {
                    self.install_mcp(true);
                } else if k == Key::Char('r') && mcp::installed(&self.clients[self.agent]) {
                    self.install_mcp(false);
                } else if back || k == Key::Char('n') || k == Key::Char('N') {
                    let agent = self.agent;
                    self.go(Screen::Agents, agent);
                }
            }
            Screen::Confirm => {
                if enter || k == Key::Char('y') || k == Key::Char('Y') {
                    self.install();
                } else if back || k == Key::Char('n') || k == Key::Char('N') {
                    let cur = if self.back == Screen::Scope { self.cur_scope() } else { self.cur };
                    self.screen = self.back;
                    self.cur = cur;
                }
            }
        }
        Ok(())
    }

    fn search_changed(&mut self, s: String) {
        self.search = s;
        self.cur = 0;
        self.top = 0;
    }

    /// The scope row that led to the confirm screen.
    fn cur_scope(&self) -> usize {
        if self.target == self.agents[self.agent].global { 0 } else { 2 }
    }

    /// The settings file the hooks go into, when hooks were chosen.
    fn hooks_file(&self) -> Option<PathBuf> {
        if !self.hooks {
            return None;
        }
        let a = &self.agents[self.agent];
        let folder = if self.target == a.global { None } else { self.target.parent() };
        Some(hooks::file(a.id, folder))
    }

    fn install(&mut self) {
        let hooks_file = self.hooks_file();
        let a = &self.agents[self.agent];
        self.message = Some(match connect(self.home, self.style, a, &self.target, hooks_file.as_deref()) {
            Ok(lines) => {
                self.done.extend(lines.iter().cloned());
                if hooks_file.is_some() && a.id == "codex" {
                    self.trust_codex = true;
                }
                lines.iter().map(|l| l.trim_start()).collect::<Vec<_>>().join("\n  ")
            }
            Err(e) => self.style.bad(&format!("✗ {}: {e}", a.name)),
        });
        let agent = self.agent;
        self.go(Screen::Agents, agent);
    }

    /// Adds (or takes out) Paragma's MCP server in the chosen app.
    fn install_mcp(&mut self, add: bool) {
        let c = &self.clients[self.agent];
        self.message = Some(match mcp_connect(self.home, self.style, c, add) {
            Ok(line) => {
                self.done.push(line.clone());
                line.trim_start().to_string()
            }
            Err(e) => self.style.bad(&format!("✗ {}: {e}", c.name)),
        });
        let agent = self.agent;
        self.go(Screen::Agents, agent);
    }

    /// What was set up, after the screen closes.
    fn summary(&self) {
        let st = self.style;
        println!();
        if self.done.is_empty() {
            println!("  {} {}", st.accent("◆ Paragma"), st.dim("nothing was set up"));
            println!();
            return;
        }
        println!("  {}", st.accent("◆ Paragma"));
        for line in &self.done {
            println!("{line}");
        }
        println!();
        println!(
            "  {} In a conversation, ask for work: the agent opens a project with {}.",
            st.ok("Ready."),
            st.bold("pg open")
        );
        println!("  {}", st.dim("Skills: pg skill coding | projects | knowledge"));
        if self.trust_codex {
            println!(
                "  {} Codex runs the new hooks once you trust them: in Codex, type /hooks and trust Paragma's.",
                st.accent("◆")
            );
        }
        println!();
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/setup_screen.rs"]
mod tests;
