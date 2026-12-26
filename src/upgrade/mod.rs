//! What a new version of pg does once, before its first command: brings what
//! `pg setup` wrote up to this version: Paragma's section in agents'
//! instruction files (only pg's own lines; the user's stay), its hooks in
//! their settings, its MCP server in the apps (the pg they start, which an
//! update may have moved). A stamp in `<home>/version`
//! says which version did it last, so a command costs one small read when
//! nothing changed. `pg setup --update` does the same at any time and says
//! what it did.
//!
//! What to update: the files `pg setup` noted when it wrote them, and, for
//! the memory in its usual place (no PARAGMA_HOME), also each agent's and
//! app's global file that holds Paragma's part, noted or not (written by an
//! older pg that kept no list, or by hand).

pub mod latest;

use crate::agents::{self, hooks, mcp};
use crate::project::{Home, files};
use crate::skills;
use crate::sync::format::numbers;
use std::path::{Path, PathBuf};

const STAMP: &str = "version";
/// The instruction files `pg setup` wrote to, one per line.
const SETUP_LIST: &str = "setup.txt";
/// The settings files `pg setup` put hooks into: agent, tab, file.
const HOOKS_LIST: &str = "hooks.txt";
/// The apps `pg setup` put the MCP server into, one id per line.
const MCP_LIST: &str = "mcp.txt";

/// Plugin managers own this executable's lifetime. Removing a plugin must
/// leave the standalone installation and its hook paths intact.
pub fn bundle_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let root = exe.parent()?.parent()?;
    root.join("paragma-bundle.json").is_file().then(|| root.to_path_buf())
}

/// Runs once per version (and whenever the instructions changed). Never
/// fails a command: what goes wrong, or keeps the user's lines aside, is
/// said on stderr.
pub fn run(home: &Home) {
    let stamp = format!("{} {:016x}", env!("CARGO_PKG_VERSION"), instructions_hash());
    let path = home.root.join(STAMP);
    let found = std::fs::read_to_string(&path).unwrap_or_default();
    if found.trim() == stamp {
        return;
    }
    // a sync set up by an earlier pg: it is this folder's
    crate::sync::guard::adopt(home);
    if bundle_root().is_some() {
        return;
    }
    // a newer pg wrote its instructions: an older one (a version taken back)
    // leaves them as they are
    let found_version = found.split_whitespace().next().unwrap_or("");
    if numbers(found_version) > numbers(env!("CARGO_PKG_VERSION")) {
        return;
    }
    if !home.root.is_dir() {
        return; // nothing set up yet: the first command that needs a home makes it
    }
    // 0.7.0's timer (the system's scheduler) is gone
    remove_timer();
    remove_left_over(home, found_version);
    crate::settings::Settings::drop_unknown(home);
    ask_before_sharing(home, found_version);
    for done in update(home) {
        match &done.outcome {
            Outcome::Failed(e) => eprintln!("pg: could not update Paragma's {} in {}: {e}", done.what, done.place),
            Outcome::Written { kept } if *kept > 0 => eprintln!(
                "pg: updated Paragma's section in {}; {} you wrote inside it now below it",
                done.place,
                crate::output::count(*kept as i64, "line")
            ),
            _ => {}
        }
    }
    let _ = files::write_atomic(&path, format!("{stamp}\n").as_bytes());
}

/// Before 1.6 an agent got personal notes only when it asked. Notes kept
/// under that promise stay so until their owner says otherwise.
fn ask_before_sharing(home: &Home, from: &str) {
    use crate::settings::Settings;
    let before = !from.is_empty() && numbers(from) < numbers("1.6.0");
    let kept = || crate::project::personal::Personal::load(home).is_ok_and(|p| !p.records.is_empty());
    if before
        && !Settings::says(home, "memory.personal")
        && kept()
        && Settings::edit(home, |s| s.personal = false).is_ok()
    {
        eprintln!(
            "pg: agents can now get your personal notes when they matter. Yours were kept before that, so it is off: pg setup --personal on turns it on"
        );
    }
}

/// 0.7.0 put `pg tend --all` in the system's scheduler (every 15 minutes)
/// when the mode was turned on; the user did not want a timer: taken out
/// once, when a newer pg first runs (upgrade/). Nothing when it is not there.
fn remove_timer() {
    // a memory somewhere else (tests, a second memory): the system is left alone
    if std::env::var_os("PARAGMA_HOME").is_some_and(|h| !h.is_empty()) {
        return;
    }
    if cfg!(windows) {
        let _ = std::process::Command::new("schtasks")
            .args(["/Delete", "/F", "/TN", "Paragma tend"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        return;
    }
    let mark = "# paragma-tend";
    let Ok(o) = std::process::Command::new("crontab").arg("-l").stderr(std::process::Stdio::null()).output() else {
        return;
    };
    let old = String::from_utf8_lossy(&o.stdout).to_string();
    if !old.contains(mark) {
        return;
    }
    let kept: Vec<&str> = old.lines().filter(|l| !l.contains(mark)).collect();
    if let Ok(mut child) = std::process::Command::new("crontab").arg("-").stdin(std::process::Stdio::piped()).spawn() {
        if let Some(mut input) = child.stdin.take() {
            use std::io::Write;
            let _ = input.write_all(
                format!(
                    "{}
",
                    kept.join(
                        "
"
                    )
                )
                .as_bytes(),
            );
        }
        let _ = child.wait();
    }
}

/// What pg kept for the features 1.1.0 took out: its own working files go.
/// The file with the user's model key stays, said once.
fn remove_left_over(home: &Home, from: &str) {
    for name in ["orders.db", "orders.db-wal", "orders.db-shm", ".decision-gemini.json", ".decision-openrouter.json"] {
        let _ = crate::safe::remove(&home.root.join(name));
    }
    let lock = home.root.join(".provider-keys");
    let _ = crate::safe::remove(&lock.join("lock"));
    crate::safe::remove_empty_dir(&lock); // only when nothing else is in it
    let keys = home.root.join("paragma.env");
    // (said by the update that took the mode out, not by each one since)
    if keys.is_file() && numbers(from) < numbers("1.1.0") {
        eprintln!(
            "pg: {} held the autonomous mode's API key. That mode is gone and pg no longer reads the file; delete it if you do not need the key",
            keys.display()
        );
    }
}

/// What one update did.
pub struct Done {
    /// "instructions", "hooks", "MCP server"
    pub what: &'static str,
    /// The file, or the app.
    pub place: String,
    pub outcome: Outcome,
}

pub enum Outcome {
    Unchanged,
    /// `kept`: the user's own lines found inside Paragma's section, kept
    /// below it.
    Written {
        kept: usize,
    },
    Failed(String),
}

/// Everywhere pg may have set something up.
pub struct Places {
    /// Instruction files.
    pub sections: Vec<PathBuf>,
    /// The agent and its file with hooks.
    pub hooks: Vec<(String, PathBuf)>,
}

pub fn places(home: &Home) -> Places {
    let mut sections = set_up_list(home);
    let mut with_hooks = hooks_list(home);
    if usual_place(home) {
        add_new(&mut sections, agents::known().into_iter().map(|a| a.global));
        for agent in hooks::AGENTS {
            let file = hooks::file(agent, None);
            if !with_hooks.iter().any(|(a, p)| a == agent && *p == file) {
                with_hooks.push((agent.to_string(), file));
            }
        }
    }
    Places { sections, hooks: with_hooks }
}

/// Nothing is set up any more: the lists of where it was go too.
pub fn forget(home: &Home) {
    for list in [SETUP_LIST, HOOKS_LIST, MCP_LIST] {
        let _ = crate::safe::remove(&home.root.join(list));
    }
}

/// Brings everything pg set up to this version; what it did, one by one.
pub fn update(home: &Home) -> Vec<Done> {
    skills::remove_general(home);
    let everywhere = usual_place(home);
    let mut out = Vec::new();

    let Places { sections, hooks: with_hooks } = places(home);
    for file in sections.into_iter().filter(|f| skills::installed(f)) {
        let outcome = match skills::install(&file) {
            Ok(skills::Written::Unchanged) => Outcome::Unchanged,
            Ok(skills::Written::Written { kept }) => Outcome::Written { kept },
            Err(e) => Outcome::Failed(crate::output::error_text(&e)),
        };
        out.push(Done { what: "instructions", place: agents::short(&file), outcome });
    }

    // the hooks and the servers run this pg, wherever this version was put
    let Ok(exe) = std::env::current_exe() else { return out };
    for (agent, file) in with_hooks.into_iter().filter(|(_, f)| hooks::installed(f)) {
        let outcome = match hooks::install(&agent, &file, &exe) {
            Ok(hooks::Change::Unchanged) => Outcome::Unchanged,
            Ok(hooks::Change::Written) => Outcome::Written { kept: 0 },
            Err(e) => Outcome::Failed(crate::output::error_text(&e)),
        };
        out.push(Done { what: "hooks", place: agents::short(&file), outcome });
    }

    let noted = mcp_list(home);
    for c in mcp::clients().into_iter().filter(|c| everywhere || noted.iter().any(|n| n == c.id)) {
        if !mcp::installed(&c) {
            continue;
        }
        let outcome = if mcp::runs(&c, &exe) {
            Outcome::Unchanged
        } else {
            match mcp::install(&c, &exe) {
                Ok(_) => Outcome::Written { kept: 0 },
                Err(e) => Outcome::Failed(crate::output::error_text(&e)),
            }
        };
        out.push(Done { what: "MCP server", place: c.name.to_string(), outcome });
    }
    out
}

/// The memory in its usual place, ~/.paragma: the agents' global files are
/// its own. A memory elsewhere (PARAGMA_HOME: a test, a second memory)
/// updates only what was set up for it.
fn usual_place(home: &Home) -> bool {
    std::env::var_os("PARAGMA_HOME").is_none_or(|p| p.is_empty())
        && std::env::home_dir().is_some_and(|h| h.join(".paragma") == home.root)
}

fn add_new(list: &mut Vec<PathBuf>, more: impl Iterator<Item = PathBuf>) {
    for p in more {
        if !p.as_os_str().is_empty() && !list.contains(&p) {
            list.push(p);
        }
    }
}

/// Keeps the file among the ones to update with a new version.
pub fn remember_setup(home: &Home, file: &Path) {
    let mut all = set_up_list(home);
    if !all.iter().any(|p| p == file) {
        all.push(file.to_path_buf());
        let text: String = all.iter().map(|p| format!("{}\n", p.display())).collect();
        let _ = files::write_atomic(&home.root.join(SETUP_LIST), text.as_bytes());
    }
}

/// Keeps the agent's settings file among the ones whose hooks a new
/// version updates.
pub fn remember_hooks(home: &Home, agent: &str, file: &Path) {
    let mut all = hooks_list(home);
    if !all.iter().any(|(a, p)| a == agent && p == file) {
        all.push((agent.to_string(), file.to_path_buf()));
        let text: String = all.iter().map(|(a, p)| format!("{a}\t{}\n", p.display())).collect();
        let _ = files::write_atomic(&home.root.join(HOOKS_LIST), text.as_bytes());
    }
}

/// Keeps the app among the ones whose MCP server a new version updates.
pub fn remember_mcp(home: &Home, client: &str) {
    let mut all = mcp_list(home);
    if !all.iter().any(|c| c == client) {
        all.push(client.to_string());
        let text: String = all.iter().map(|c| format!("{c}\n")).collect();
        let _ = files::write_atomic(&home.root.join(MCP_LIST), text.as_bytes());
    }
}

fn hooks_list(home: &Home) -> Vec<(String, PathBuf)> {
    std::fs::read_to_string(home.root.join(HOOKS_LIST))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(a, p)| (a.to_string(), PathBuf::from(p)))
        .collect()
}

fn set_up_list(home: &Home) -> Vec<PathBuf> {
    std::fs::read_to_string(home.root.join(SETUP_LIST))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(PathBuf::from)
        .collect()
}

fn mcp_list(home: &Home) -> Vec<String> {
    std::fs::read_to_string(home.root.join(MCP_LIST))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// Changes when the section changes, also within one version.
fn instructions_hash() -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut add = |s: &str| {
        for b in s.bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    add(&skills::section());
    h
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/upgrade/mod.rs"]
mod tests;
