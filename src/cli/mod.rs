//! The commands. Each one lives in its own file; this one parses the
//! command line and works out which project a command is about.

mod act;
mod archive;
mod ask;
mod batch;
mod doctor;
mod find;
mod finish;
mod git;
mod git_screen;
mod help;
pub mod hook;
mod import;
mod key_window;
mod link;
pub(crate) mod ls;
mod mcp;
pub(crate) mod mv;
mod open;
pub(crate) mod perceive;
mod personal;
mod read;
mod ripple;
pub(crate) mod rm;
mod run;
mod screen;
mod setup;
mod setup_screen;
mod skill;
mod sleep;
mod steps;
mod summary;
mod target;
mod tell;
mod trash;
mod tree;
mod undo;
pub(crate) mod write;

use crate::project::{Home, Project};
use crate::safe;
use crate::state::links::Links;
use anyhow::Result;
use clap::{Parser, Subcommand};
pub use hook::last_ran as hook_ran;
pub use ls::without_a_question;
use std::path::PathBuf;
use std::process::ExitCode;
pub use undo::changes_of;

/// pg --help: the commands by what they do. Looking changes nothing;
/// changing memory is write, mv, rm and undo.
const HELP: &str = "{about}

{usage-heading} {usage}

Work:
  Personal memory (what the user wants from every agent, in every project): add --user to write, find, read, ls, mv or rm.
  open    Start or continue a project's work here and get its brief: goal, steps, last handoff, skills, matching rules
  finish  End this conversation's work: tick off its steps, save its handoff for the next one
  steps   The project's steps with their numbers, and the questions waiting on the user; --take, --defer, --drop, --edit one
  run     Run the tests or a build: what fails, what is new, flaky or fixed, and the known fix

Look (they change nothing):
  find    Search memory: a topic, a question, an error line, a file or a code name (notes, skills, records, code)
  read    A note, a skill, a rule, a record, code (a function by name: what calls it and tests it; file:10-20) or part of a document
  ls      Projects, a project's notes, its code (--code), what changed in it (--changed), to-dos (--todo), due dates (--due)

Change memory:
  write   A note or skill, a rule, decision or error, a secret, a file (--file), a due date, a table row;
          for the others: --tell; for the user: --ask, --answer
  mv      Rename or move a note, a folder or a project
  rm      Take a note, a rule, a folder or a project out of memory (kept in .archive/ unless --hard)
  undo    Take back the last change to memory, or a numbered one (--list)
  trash   What changes overwrote or removed, kept 30 days for undo; empty deletes it for good

Set up and keep:
  setup   Connect Paragma to your coding agents
  sync    Keep the memory on GitHub, a git host, a cloud folder or WebDAV; backups
  link    The folders a project's code is in
  doctor  Check the project's notes, code and indexes (--maintenance; --experts: what the three experts said and did; --usage)
  skill   The project's own skills: how things are done here
  batch   Several pg commands in one call, as JSON
  mcp     Paragma as an MCP server over stdio

Options:
{options}
";

#[derive(Parser)]
#[command(
    name = "pg",
    bin_name = "pg",
    version,
    about = "Paragma: project memory for coding agents (rules, decisions, errors and their fixes, notes)",
    help_template = HELP
)]
struct Cli {
    /// The project to work in (default: the project linked to this folder)
    #[arg(long, short = 'p', global = true)]
    project: Option<String>,

    /// Most tokens of output
    #[arg(long, global = true, default_value_t = 1200)]
    budget: usize,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start or continue a project's work here and get its brief: goal, steps, last handoff, matching rules
    #[command(after_help = help::OPEN)]
    Open(open::Args),
    /// End this conversation's work: tick off its steps, save its handoff for the next one
    #[command(after_help = help::FINISH)]
    Finish(finish::Args),
    /// The project's steps with their numbers (as pg finish --done takes them); --drop or --edit one
    #[command(after_help = help::STEPS)]
    Steps(steps::Args),
    /// Gone: pg write --ask "..." keeps a question; pg write --answer <number> "..." answers it; pg steps lists them
    #[command(hide = true)]
    Ask(Gone),
    /// Gone: pg write --answer <number> "..."
    #[command(hide = true)]
    Answer(Gone),
    /// Search memory: a topic, a question, an error line, a file or a code name
    #[command(after_help = help::FIND)]
    Find(find::Args),
    /// Compatibility alias for the owner-local User scope
    #[command(hide = true)]
    Personal(personal::Args),
    /// Print a note (id, path), one rule, or code: file#Function, file:10-20
    #[command(after_help = help::READ)]
    Read(read::Args),
    /// Write a note or folder/, a rule, decision or error (--rule, --decision, --error), or a secret (--secret)
    #[command(override_help = help::WRITE)]
    Write(Box<write::Args>),
    /// Run the tests or a build: what fails, what is new, flaky or fixed, and the known fix
    #[command(after_help = help::RUN)]
    Run(run::Args),
    /// The map of the project's code (now: pg ls --code, pg ls <code folder or file>)
    #[command(hide = true)]
    Tree(tree::Args),
    /// Gone: pg read <function> (what calls it and tests it); pg ls --changed (what changed and what it reaches)
    #[command(hide = true)]
    Ripple(Gone),
    /// Gone: pg write --tell "..."
    #[command(hide = true)]
    Tell(Gone),
    /// Several pg commands in one call, as JSON: those that only look run side by side, each answers on its own
    Batch(batch::Args),
    /// Take back the last change to memory, or a numbered one
    #[command(after_help = help::UNDO)]
    Undo(undo::Args),
    /// What changes overwrote or removed, kept for pg undo
    Trash(trash::Args),
    /// Projects, a project's folders and notes, its code (a code folder or file, --code), to-dos (--todo), due dates (--due)
    #[command(after_help = help::LS)]
    Ls(ls::Args),
    /// The folders a project's code is in: list, link one (default: here), --replace the others, --remove one
    Link(link::Args),
    /// Rename or move a note, a folder or a project
    #[command(alias = "rename", after_help = help::MV)]
    Mv(mv::Args),
    /// Take a note, a rule, a folder or a project out of memory (kept in .archive/ unless --hard; pg undo brings it back)
    Rm(rm::Args),
    /// Check the project's notes, code and indexes
    #[command(after_help = help::DOCTOR)]
    Doctor(doctor::Args),
    /// Connect Paragma to your coding agents (Claude Code, Codex, Antigravity, OpenCode)
    Setup(setup::Args),
    /// The project's own skills: how things are done here; with a name, that skill
    Skill(skill::Args),
    /// Keep the memory in one place, the same on every computer (GitHub, any git host, a cloud folder, WebDAV);
    /// backups of the whole memory, and their restore
    #[command(after_help = help::SYNC)]
    Sync(git::Args),
    /// pg sync, with the GitHub screen when alone in a terminal
    #[command(hide = true)]
    Git(git::Args),
    /// Paragma as an MCP server over stdio, for clients without hooks: claude mcp add paragma -- pg mcp
    Mcp(mcp::Args),
    /// Answers an agent's hook (put in place by pg setup): the event as JSON on stdin
    #[command(hide = true)]
    Hook(hook::Args),
    /// The work done after pg finish, in the background (what may be outdated, what could be tidier)
    #[command(hide = true)]
    Sleep(sleep::Args),
    /// Looks up npm's newest pg, in the background once a day, for the brief
    #[command(hide = true)]
    Latest,
    /// Computes the vectors that wait (embed/store.rs), in the background
    /// The window a user pastes a key into (pg write --secret "<title>" opens it)
    #[command(hide = true, name = "key-window")]
    KeyWindow(key_window::Args),
    #[command(hide = true)]
    Vectors,
}

impl Command {
    fn owner_only(&self) -> bool {
        match self {
            Self::Link(a) => a.needs_owner(),
            _ => false,
        }
    }

    fn owner_file_operation(&self) -> bool {
        match self {
            Self::Mcp(a) => a.local_file_edits(),
            Self::Find(a) => a.owner_file_operation(),
            Self::Read(a) => a.owner_file_operation(),
            Self::Write(a) => a.owner_file_operation(),
            Self::Ls(a) => a.owner_file_operation(),
            Self::Mv(a) => a.owner_file_operation(),
            _ => false,
        }
    }

    fn private_user(&self) -> bool {
        match self {
            Self::Personal(_) => true,
            Self::Find(a) => a.user,
            Self::Read(a) => a.user,
            Self::Write(a) => a.user,
            Self::Ls(a) => a.user,
            Self::Mv(a) => a.user,
            Self::Rm(a) => a.user,
            _ => false,
        }
    }
}

fn owner_only_args(argv: &[String]) -> bool {
    if !argv.iter().any(|s| s == "link") {
        return false;
    }
    parse_args(argv).is_ok_and(|cli| cli.command.is_some_and(|command| command.owner_only()))
}

fn owner_file_args(argv: &[String]) -> bool {
    parse_args(argv).is_ok_and(|cli| cli.command.is_some_and(|command| command.owner_file_operation()))
}

fn private_user_args(argv: &[String]) -> bool {
    if !argv.iter().any(|arg| matches!(arg.as_str(), "--user" | "personal")) {
        return false;
    }
    parse_args(argv).is_ok_and(|cli| cli.command.is_some_and(|command| command.private_user()))
}

/// Before a text argument that begins with a dash, for clap: it would take
/// "- a list line" for an option. `text_value` takes it off again.
const TEXT: char = '\u{1}';

/// The commands whose own words are a text.
const TEXTS: [&str; 3] = ["write", "find", "finish"];

/// Reads a command line (without the program's name). A text of several
/// words that begins with a dash is a text, never an option; what clap
/// says of the line as it was given is the error.
fn parse_args(args: &[String]) -> std::result::Result<Cli, clap::Error> {
    let read = |args: &[String]| Cli::try_parse_from(std::iter::once("pg").chain(args.iter().map(String::as_str)));
    let error = match read(args) {
        Ok(cli) => return Ok(cli),
        Err(e) => e,
    };
    if let Some(now) = removed(&error) {
        return Err(Cli::command_error(now));
    }
    let texts = batch::command_args(args).first().is_some_and(|c| TEXTS.contains(&c.as_str()));
    if error.kind() != clap::error::ErrorKind::UnknownArgument || !texts {
        return Err(error);
    }
    // "--name=a value" is an option; so may be the word after an option
    let is_text = |s: &str| {
        let first = s.split(char::is_whitespace).next().unwrap_or(s);
        s.starts_with('-') && first.len() < s.len() && !(first.starts_with("--") && first.contains('='))
    };
    let mut marked = args.to_vec();
    for i in (0..args.len()).filter(|&i| is_text(&args[i])) {
        marked[i].insert(0, TEXT);
        if i > 0 && args[i - 1].starts_with("--") && !is_text(&args[i - 1]) && read(&marked).is_err() {
            marked[i].remove(0);
        }
    }
    read(&marked).map_err(|_| error)
}

/// Options that are gone, with what to do instead.
const REMOVED: &[(&str, &str)] = &[
    ("--share", "a bridge brings all of a project's notes: pg link --with <project>"),
    ("--unshare", "pg link --without <project> takes a bridge down"),
    ("--with-project", "pg link --with <project>"),
    ("--bridges", "pg find looks over the project's bridges by itself"),
    ("--order", "put commands that depend on each other in one pg batch: each one waits for the ones before it"),
    ("--remote-config", "pg sync connect keeps the memory the same on every computer"),
    ("--autonomy", AUTONOMY),
    ("--autonomy-key", AUTONOMY),
    ("--orchestration", AUTONOMY),
    ("--job-off", AUTONOMY),
    ("--job-on", AUTONOMY),
    ("--provider", AUTONOMY),
    ("--model", AUTONOMY),
    ("--token-cap", AUTONOMY),
    ("--commits-file", AUTONOMY),
    ("--import-files", FILES),
    ("--apply-files", FILES),
    ("--expect-files", FILES),
    ("--replace-text", "change the text in its own file and keep it again: pg write <note> --file <path> --attach"),
    ("--excerpt", DESCRIBE),
    ("--caption", DESCRIBE),
    ("--forget-excerpts", DESCRIBE),
    ("--file-tags", DESCRIBE),
    ("--table", TABLE),
    ("--under", TABLE),
    ("--uncheck", "open the note and put [ ] back"),
];
/// Options agents tried that never were: the command for it.
const ELSEWHERE: &[(&str, &str)] = &[
    ("--delete", "pg rm <id> takes a note or record out; pg undo brings it back"),
    ("--search", "pg find \"<topic>\""),
    (
        "--type",
        "a folder says what a note is: pg write <folder>/<name> \"...\"; a record has its own option (--rule, --decision, --error)",
    ),
    ("--note", "pg write <folder>/<name> \"...\""),
    ("--personal", "pg write --user \"...\", pg find --user \"...\", pg ls --user; on or off: pg setup --personal on"),
    ("--answers", "pg write --answer <number> \"...\" for each, together in one pg batch"),
];
const FILES: &str = "pg write <note> --file <path> --file <path> keeps them all";
const DESCRIBE: &str = "say what the file is: pg write <file reference> --description \"...\"";
const TABLE: &str = "read the note, change the table, and write it back";
const AUTONOMY: &str = "the autonomous mode is out of pg; pg doctor lists what could be tidier";

/// What took the place of the option this error is about, when it is gone.
fn removed(error: &clap::Error) -> Option<String> {
    use clap::error::{ContextKind, ContextValue};
    if error.kind() != clap::error::ErrorKind::UnknownArgument {
        return None;
    }
    let Some(ContextValue::String(arg)) = error.get(ContextKind::InvalidArg) else { return None };
    let name = arg.split(['=', ' ']).next()?;
    let of = |list: &[(&'static str, &'static str)]| list.iter().find(|(option, _)| *option == name).copied();
    of(REMOVED)
        .map(|(gone, now)| format!("{gone} is gone: {now}"))
        .or_else(|| of(ELSEWHERE).map(|(option, now)| format!("no {option} here: {now}")))
}

impl Cli {
    fn command_error(message: String) -> clap::Error {
        use clap::CommandFactory;
        Cli::command().error(clap::error::ErrorKind::UnknownArgument, message)
    }
}

fn text_value(s: &str) -> std::result::Result<String, std::convert::Infallible> {
    Ok(s.strip_prefix(TEXT).unwrap_or(s).to_string())
}

/// The arguments of a command that is gone: whatever they were.
#[derive(clap::Args)]
struct Gone {
    #[arg(allow_hyphen_values = true, trailing_var_arg = true)]
    _rest: Vec<String>,
}

/// What took the place of a command that is gone (0.6).
fn gone(name: &str) -> anyhow::Error {
    let now = match name {
        "ask" => {
            "pg write --ask \"...\" keeps a question for the user; pg write --answer <number> \"...\" answers it; pg steps lists them"
        }
        "answer" => "pg write --answer <number> \"...\" (pg steps lists the questions)",
        "tell" => "pg write --tell \"...\" (the other conversations here see it once)",
        _ => {
            "pg read <function> says what calls it and tests it; pg ls --changed what changed and what it reaches; pg run and pg finish say the callers a change left behind by themselves"
        }
    };
    fail(USAGE, format!("pg {name} is gone: {now}"))
}

/// The command line with its command.
struct Parsed {
    project: Option<String>,
    budget: usize,
    command: Command,
}

/// A kind of sync place, for people (the interface's Sync).
pub fn sync_kind_name(kind: &str) -> &'static str {
    git::kind_name(kind)
}

/// What pg did by itself, said for people (the interface's activity).
pub fn undo_describe(e: &crate::state::journal::Entry) -> String {
    undo::describe(e)
}

/// What every command needs.
pub struct Context {
    pub home: Home,
    /// The project the command is about, if any.
    pub project: Option<Project>,
    pub budget: usize,
    pub cwd: PathBuf,
}

/// An error with the exit code it should end the program with.
#[derive(Debug)]
pub struct Exit {
    pub code: u8,
    pub message: String,
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Exit {}

/// Exit codes: 0 ok, 1 nothing found, 2 usage, 3 not found, 7 internal.
pub fn fail(code: u8, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Exit { code, message: message.into() })
}

pub const NOTHING_FOUND: u8 = 1;
pub const USAGE: u8 = 2;
pub const NOT_FOUND: u8 = 3;

/// Set by pg for a pg it starts with arguments too long for a command line.
const ARGS_ON_STDIN: &str = "PARAGMA_ARGS_ON_STDIN";

pub fn run() -> ExitCode {
    let mut args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    if args.is_empty() && std::env::var_os(ARGS_ON_STDIN).is_some() {
        // SAFETY: nothing else runs yet; what this pg starts is not to read
        // its own arguments there
        unsafe { std::env::remove_var(ARGS_ON_STDIN) };
        let read = std::io::read_to_string(std::io::stdin()).ok();
        args = read.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    }
    let cli = parse_args(&args).unwrap_or_else(|e| e.exit());
    match dispatch(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => match e.downcast_ref::<Exit>() {
            Some(x) if x.code == NOTHING_FOUND => {
                println!("{}", x.message);
                ExitCode::from(x.code)
            }
            Some(x) => {
                eprintln!("pg: {}", x.message);
                ExitCode::from(x.code)
            }
            None if crate::db::denied(&e) => {
                eprintln!(
                    "pg: {}
{}",
                    crate::output::error_text(&e),
                    not_let_in(&Home::locate())
                );
                ExitCode::from(7)
            }
            None if crate::db::broken(&e) => {
                eprintln!(
                    "pg: {}
a file of pg's own is damaged: pg doctor finds it and makes it again",
                    crate::output::error_text(&e)
                );
                ExitCode::from(7)
            }
            None => {
                eprintln!("pg: {}", crate::output::error_text(&e));
                ExitCode::from(7)
            }
        },
    }
}

/// What to do when pg may not read or write a file it needs.
fn not_let_in(home: &Home) -> String {
    format!(
        "pg was not let in, and nothing was changed. It keeps memory in {} and writes there on most commands. \
         An agent in a sandbox: run this command outside it, or ask the user to let pg write there; do not point \
         pg at another folder, that is an empty memory. Else a file or folder there is read-only",
        home.root.display()
    )
}

/// Takes the corrections made in the copies of the project's skills into
/// them (project/publish.rs), before a command looks at them.
pub(crate) fn take_in_skills(cx: &Context, project: &Project) {
    if crate::settings::Settings::load(&cx.home).skill_copies {
        crate::project::publish::take_in(project, &cx.code_dirs(project));
    }
}

/// Brings the copies of the project's skills in its code folders up to date
/// (project/publish.rs), or takes them out when the setting is off.
pub(crate) fn copy_skills(cx: &Context, project: &Project) {
    use crate::project::publish;
    let folders = cx.code_dirs(project);
    match crate::settings::Settings::load(&cx.home).skill_copies {
        true => publish::publish(project, &folders),
        false => publish::withdraw(project, &folders),
    };
}

fn dispatch(cli: Cli) -> Result<()> {
    crate::output::mark("parsed");
    // pg alone: the interface for people, in a terminal; else the commands
    let Some(command) = cli.command else {
        use std::io::IsTerminal;
        if std::io::stdout().is_terminal() && std::io::stdin().is_terminal() {
            let home = Home::locate();
            crate::sync::format::ready(&home)?;
            crate::upgrade::run(&home);
            crate::sync::backup::daily_check(&home);
            let cx = context(cli.project.as_deref(), cli.budget)?;
            return crate::ui::run(home, cx.project);
        }
        use clap::CommandFactory;
        Cli::command().print_help()?;
        return Ok(());
    };
    // Like --help, the setup guide must work before pg can write to its home.
    if let Command::Setup(a) = &command
        && setup::show_guide(a)?
    {
        return Ok(());
    }
    // An agent's hook only observes, and must not fail its command.
    if !matches!(command, Command::Hook(_)) {
        crate::sync::format::ready(&Home::locate())?;
    }
    if command.owner_only() && std::env::var_os(personal::PROJECT_MCP).is_some() {
        return Err(fail(
            USAGE,
            "access configuration and unrestricted project graphs are local owner operations, not a project MCP tool",
        ));
    }
    if command.owner_file_operation() && std::env::var_os(personal::PROJECT_MCP).is_some() {
        return Err(fail(
            USAGE,
            "managed-file access requires separately granted typed MCP tools; the local owner can import files",
        ));
    }
    // what the command changes in memory is one change, which pg undo takes
    // back (the MCP server makes one of each call)
    let change = (!matches!(command, Command::Mcp(_)))
        .then(|| safe::change(made_by(&command), &usage_of(&command, None).unwrap_or_default()));
    if matches!(&command,Command::Mcp(a) if a.local_file_edits()) {
        let Command::Mcp(a) = command else { unreachable!() };
        return mcp::run(&context(cli.project.as_deref(), cli.budget)?, a, cli.project.is_some());
    }
    let user_args = || -> Result<Home> {
        if cli.project.is_some() {
            return Err(fail(USAGE, "User scope cannot be combined with a project"));
        }
        Ok(Home::locate())
    };
    // Owner-local commands do not enter project resolution, activity,
    // backups, sync, hooks, or autonomous jobs.
    let command = match command {
        Command::Personal(a) => {
            let home = user_args()?;
            return personal::run(&home, cli.budget, a);
        }
        Command::Find(a) if a.user => return a.run_user(&user_args()?, cli.budget),
        Command::Read(a) if a.user => return a.run_user(&user_args()?, cli.budget),
        // Hooks and their read-only diagnostics never get blanket upgrade,
        // backup, or autonomous work merely by passing through the dispatcher.
        Command::Hook(a) => return hook::run(a),
        // nothing before it either: what is pasted early must not be shown
        Command::KeyWindow(a) => {
            return key_window::unseen(|| key_window::run(&context(cli.project.as_deref(), cli.budget)?, a));
        }
        Command::Write(a) if a.asks_for_a_key() => {
            return key_window::unseen(|| write::run(&context(cli.project.as_deref(), cli.budget)?, *a));
        }
        Command::Doctor(a) if a.hooks => return doctor::run(&context(cli.project.as_deref(), cli.budget)?, a),
        // This preview uses local input only. Unlike an ordinary project
        // read, it must not schedule upgrades, backup, look or Decision.
        Command::Read(a) if a.attachment => return a.run_attachment(&context(cli.project.as_deref(), cli.budget)?),
        Command::Write(a) if a.user => {
            let home = user_args()?;
            return a.run_user(&home);
        }
        Command::Ls(a) if a.user => return a.run_user(&user_args()?, cli.budget),
        Command::Mv(a) if a.user => {
            let home = user_args()?;
            return a.run_user(&home);
        }
        Command::Rm(a) if a.user => {
            let home = user_args()?;
            return a.run_user(&home);
        }
        command => command,
    };
    let cli = Parsed { project: cli.project, budget: cli.budget, command };
    if cli.command.only_looks() {
        crate::db::only_looks();
    }
    let home = Home::locate();
    crate::upgrade::run(&home);
    // the daily backup, when it is on and none was made today
    crate::sync::backup::daily_check(&home);
    crate::code::files::keep_listings_in(home.projects_dir().join(".pg").join("listings"));
    crate::output::mark("upgrade checked");
    let cx = context(cli.project.as_deref(), cli.budget)?;
    if let (Some(change), Some(project)) = (&change, &cx.project) {
        change.from(&project.name);
    }
    crate::output::mark("context");
    if let Some(what) = usage_of(&cli.command, cx.project.as_ref()) {
        crate::state::usage::add(&cx.home, &what);
    }
    // what may change memory, or starts work that should see what other
    // computers sent: synced in the background afterwards
    let syncs = matches!(
        cli.command,
        Command::Open(_) | Command::Finish(_) | Command::Write(_) | Command::Mv(_) | Command::Rm(_)
    ) || matches!(&cli.command, Command::Steps(a) if a.changes())
        || matches!(&cli.command, Command::Undo(a) if a.changes());
    // started before too: a command that stops early (its output closed)
    // still syncs; the sync waits for a quiet moment anyway
    if syncs {
        crate::sync::trigger(&cx.home);
    }
    // (before the command, so bare pg undo still takes back the command)
    if syncs
        && !matches!(cli.command, Command::Undo(_))
        && let Some(p) = &cx.project
    {
        take_in_skills(&cx, p);
    }
    // the commands agents call as they work: the code expert looks in the
    // background at what their changes left behind (said at the next one)
    let writes = matches!(cli.command, Command::Write(_) | Command::Finish(_) | Command::Rm(_) | Command::Mv(_));
    let result = run_command(&cx, cli.command, cli.project.is_some());
    if crate::db::copied() && result.is_ok() {
        eprintln!(
            "pg: memory is read-only from here: this is what it holds; to write, run pg outside the sandbox (Codex: pg setup codex --allow, when the user wants it)"
        );
    }
    // where it went, when nothing in the command or the folder says so
    if writes
        && result.is_ok()
        && cli.project.is_none()
        && let Some(p) = cx.project.as_ref().filter(|_| follows(&cx))
    {
        println!("in project {}, which this conversation opened", p.name);
    }
    // the skills an agent finds by itself follow the ones in memory
    if syncs && let Some(p) = &cx.project {
        copy_skills(&cx, p);
    }
    if syncs {
        crate::sync::trigger(&cx.home);
    }
    result
}

impl Command {
    /// Whether it changes nothing the user would miss.
    fn only_looks(&self) -> bool {
        match self {
            Command::Find(_) | Command::Read(_) | Command::Ls(_) | Command::Tree(_) => true,
            Command::Open(a) => a.only_looks(),
            Command::Steps(a) => a.only_looks(),
            _ => false,
        }
    }
}

/// Whose change what a command does in memory is.
fn made_by(c: &Command) -> safe::By {
    match c {
        Command::Sync(a) | Command::Git(a) if !a.restores() => safe::By::Sync,
        Command::Open(_)
        | Command::Finish(_)
        | Command::Steps(_)
        | Command::Write(_)
        | Command::Mv(_)
        | Command::Rm(_)
        | Command::Link(_)
        | Command::Personal(_)
        | Command::Setup(_)
        | Command::Skill(_)
        | Command::Doctor(_)
        | Command::Sync(_)
        | Command::Git(_)
        | Command::Undo(_)
        | Command::Trash(_)
        | Command::KeyWindow(_) => safe::By::User,
        _ => safe::By::Pg,
    }
}

/// The command as the usage count has it ("write decision", "find"); none
/// for pg's own background work.
fn usage_of(c: &Command, project: Option<&Project>) -> Option<String> {
    let name = match c {
        Command::Open(_) => "open",
        Command::Finish(_) => "finish",
        Command::Steps(_) => "steps",
        Command::Ask(_) => "ask (gone)",
        Command::Answer(_) => "answer (gone)",
        Command::Find(_) => "find",
        Command::Personal(_) => return None,
        Command::Read(_) => "read",
        Command::Write(a) => return Some(format!("write {}", a.kind(project))),
        Command::Run(_) => "run",
        Command::Tree(_) => "tree",
        Command::Ripple(_) => "ripple (gone)",
        Command::Tell(_) => "tell (gone)",
        Command::Batch(_) => "batch",
        Command::Undo(_) => "undo",
        Command::Trash(_) => "trash",
        Command::Ls(_) => "ls",
        Command::Link(_) => "link",
        Command::Mv(_) => "mv",
        Command::Rm(_) => "rm",
        Command::Doctor(_) => "doctor",
        Command::Setup(_) => "setup",
        Command::Skill(_) => "skill",
        Command::Sync(_) | Command::Git(_) => "sync",
        Command::Mcp(_)
        | Command::Hook(_)
        | Command::Sleep(_)
        | Command::Latest
        | Command::Vectors
        | Command::KeyWindow(_) => return None,
    };
    Some(name.to_string())
}

fn run_command(cx: &Context, command: Command, explicit_project: bool) -> Result<()> {
    match command {
        Command::Open(a) => open::run(cx, a),
        Command::Finish(a) => finish::run(cx, a),
        Command::Steps(a) => steps::run(cx, a),
        Command::Ask(_) => Err(gone("ask")),
        Command::Answer(_) => Err(gone("answer")),
        Command::Find(a) => find::run(cx, a),
        Command::Personal(a) => personal::run(&cx.home, cx.budget, a),
        Command::Read(a) => read::run(cx, a),
        Command::Write(a) => write::run(cx, *a),
        Command::Run(a) => run::run(cx, a),
        Command::Tree(a) => tree::run(cx, a),
        Command::Ripple(_) => Err(gone("ripple")),
        Command::Ls(a) => ls::run(cx, a),
        Command::Link(a) => link::run(cx, a),
        Command::Mv(a) => mv::run(cx, a),
        Command::Rm(a) => rm::run(cx, a),
        Command::Sleep(a) => sleep::run(cx, a),
        Command::Vectors => crate::embed::store::run(&cx.home, cx.project.as_ref()),
        Command::KeyWindow(_) => Ok(()), // answered before
        Command::Latest => {
            crate::upgrade::latest::look_up_latest(&cx.home);
            Ok(())
        }
        Command::Tell(_) => Err(gone("tell")),
        Command::Batch(a) => batch::run(cx, a),
        Command::Undo(a) => undo::run(cx, a),
        Command::Trash(a) => trash::run(&cx.home, a),
        Command::Mcp(a) => mcp::run(cx, a, explicit_project),
        Command::Doctor(a) => doctor::run(cx, a),
        Command::Setup(a) => setup::run(cx, a),
        Command::Skill(a) => skill::run(cx, a),
        Command::Git(a) => git::run(cx, a, true),
        Command::Sync(a) => git::run(cx, a, false),
        Command::Hook(_) => unreachable!("answered above"),
    }
}

/// The project: --project, else $PARAGMA_PROJECT, else the one linked to
/// this folder; in a folder of none, the one this agent's conversation opened
/// by name.
fn context(flag: Option<&str>, budget: usize) -> Result<Context> {
    let home = Home::locate();
    let cwd = std::env::current_dir()?;
    let env = std::env::var("PARAGMA_PROJECT").ok().filter(|s| !s.is_empty());
    let name = match flag.map(str::to_string).or(env) {
        Some(n) => Some(n),
        None => Links::load(&home)
            .projects_of(&cwd)
            .into_iter()
            .find(|p| home.project(p).is_some())
            .or_else(|| memory_folder_project(&home, &cwd))
            .or_else(|| {
                let agent = crate::state::conversation::agent_session();
                let opened = || crate::state::opened::of(&home, crate::state::conversation::key());
                opened().filter(|p| agent && home.project(p).is_some())
            }),
    };
    let project = match name {
        Some(n) => Some(match home.project(&n) {
            Some(p) => p,
            None => {
                let said = undo::removed(&home, &n)?.unwrap_or_else(|| format!("no project {n:?} (projects: pg ls)"));
                return Err(fail(NOT_FOUND, said));
            }
        }),
        None => None,
    };
    Ok(Context { home, project, budget, cwd })
}

/// Whether the project at work is the one the conversation opened, the folder
/// being none's.
fn follows(cx: &Context) -> bool {
    std::env::var_os("PARAGMA_PROJECT").is_none_or(|p| p.is_empty())
        && Links::load(&cx.home).projects_of(&cx.cwd).iter().all(|p| cx.home.project(p).is_none())
        && memory_folder_project(&cx.home, &cx.cwd).is_none()
}

/// In a project's own folder in memory (~/.paragma/projects/shop, or a
/// folder in it): that project.
fn memory_folder_project(home: &Home, cwd: &std::path::Path) -> Option<String> {
    let projects = home.projects_dir();
    let rest = match cwd.strip_prefix(&projects) {
        Ok(r) => r.to_path_buf(),
        // the same folder written another way (case, a link)
        Err(_) => {
            let (c, p) = (std::fs::canonicalize(cwd).ok()?, std::fs::canonicalize(&projects).ok()?);
            let (cl, pl) = (c.to_string_lossy().to_lowercase(), p.to_string_lossy().to_lowercase());
            if cfg!(windows) && cl.starts_with(&pl) {
                std::path::PathBuf::from(
                    &c.to_string_lossy()[p.to_string_lossy().len()..].trim_start_matches(['\\', '/']),
                )
            } else {
                c.strip_prefix(&p).ok()?.to_path_buf()
            }
        }
    };
    let name = rest.components().next()?.as_os_str().to_str()?.to_string();
    home.project(&name).map(|p| p.name)
}

/// What takes out more than an agent or a script should is the owner's own
/// act: at their terminal, with no agent session around. `what` says what it
/// does.
pub(crate) fn owner_only(what: &str) -> Result<()> {
    use std::io::IsTerminal;
    let agent = crate::state::conversation::agent_session();
    if agent || !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(fail(
            USAGE,
            format!("{what}: only you do that, in your own terminal (not an agent, a script or MCP)"),
        ));
    }
    Ok(())
}

/// Masks the secrets in text an agent hands over (record/secrets.rs),
/// collecting what kinds were found.
pub fn masked(text: &mut String, found: &mut Vec<&'static str>) {
    let (clean, kinds) = crate::record::secrets::mask(text);
    *text = clean;
    found.extend(kinds);
}

/// Masks every given text; None when there were no secrets.
pub fn mask_all<'a>(texts: impl IntoIterator<Item = &'a mut String>) -> Option<String> {
    let mut found = Vec::new();
    for t in texts {
        masked(t, &mut found);
    }
    crate::record::secrets::warning(&found)
}

/// Projects named when none is here.
pub(crate) const NAMED: usize = 20;

impl Context {
    /// The code folders linked to a project.
    pub fn code_dirs(&self, project: &Project) -> Vec<PathBuf> {
        let private = crate::project::personal::ProjectBoundary::new(&self.home.root);
        Links::load(&self.home)
            .folders_of(&project.name)
            .into_iter()
            .map(PathBuf::from)
            .filter(|d| d.is_dir() && !private.data_path(d))
            .collect()
    }

    /// The command's project, or an error saying how to pick one.
    pub fn need_project(&self) -> Result<&Project> {
        self.project.as_ref().ok_or_else(|| {
            let names: Vec<String> = self.home.projects().into_iter().map(|p| p.name).collect();
            let there = match names.len() {
                0 => String::new(),
                n => format!(
                    "one that fits: --project <name> ({}{}); none fits: ",
                    names[..n.min(NAMED)].join(", "),
                    if n > NAMED { ", ... pg ls" } else { "" }
                ),
            };
            fail(
                USAGE,
                format!(
                    "no project here, nothing was done. {there}pg open <name> --goal \"...\" makes one, and your next commands work on it"
                ),
            )
        })
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/mod.rs"]
mod tests;
