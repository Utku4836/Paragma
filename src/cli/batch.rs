//! pg batch: several pg commands in one call. Those that only look (find,
//! read, tree, ripple, ls, skill, the steps and questions as they are) run
//! side by side; one that changes memory or runs something waits for the
//! ones before it and goes alone, so a later command sees what an earlier
//! one wrote. Each answers on its own, in the order given.
//!
//! ```text
//! pg batch '[["find", "refund window"], ["read", "e12"], ["read", "Refund"]]'
//! pg batch < commands.json
//! ```

use super::{Context, USAGE, fail};
use anyhow::Result;
use serde_json::Value;
use std::io::Read;
use std::path::Path;

#[derive(clap::Args)]
pub struct Args {
    /// The commands: one a line ("find refund" / "read e12"), or JSON, a list of argument lists ([["find", "refund"]]); without it, read from stdin
    commands: Option<String>,
}

/// A command line's words, as a shell splits them: "..." and '...' keep
/// spaces, a backslash and a quote inside double quotes is a quote.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') if chars.peek() == Some(&'"') => cur.push(chars.next().unwrap_or('"')),
            (Some(_), c) => cur.push(c),
            // an apostrophe inside a word is one: don't, Utku'nun
            (None, '\'') if cur.ends_with(char::is_alphanumeric) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Commands in one batch at most.
pub const MOST: usize = 32;

pub fn run(cx: &Context, a: Args) -> Result<()> {
    let text = match a.commands {
        Some(t) => t,
        None => {
            let mut t = String::new();
            std::io::stdin().read_to_string(&mut t)?;
            t
        }
    };
    let commands = parse(&text).map_err(|e| fail(USAGE, e))?;
    // the batch's project and budget, for a command that names none of its own
    let mut globals = vec!["--budget".to_string(), cx.budget.to_string()];
    if let Some(p) = &cx.project {
        globals.extend(["--project".to_string(), p.name.clone()]);
    }
    let run: Vec<Vec<String>> = commands.iter().map(|c| with_globals(c.clone(), &globals)).collect();
    let done = run_all(&cx.cwd, &run);
    // each named as it was given
    print!("{}", report(&commands, &done));
    if any_failed(&commands, &done) {
        return Err(fail(7, "a command of the batch failed (above)"));
    }
    Ok(())
}

/// The batch's commands: one a line, as in a shell (`find "refund window"`,
/// a leading `pg` left out), or JSON: a list of argument lists, or of
/// objects with "args".
pub fn parse(text: &str) -> Result<Vec<Vec<String>>, String> {
    let v: Value = if text.trim_start().starts_with('[') {
        serde_json::from_str(text.trim()).map_err(|e| {
            format!(
                "give the commands one a line (find refund), or as JSON, a list of argument lists: [[\"find\", \"refund\"], [\"read\", \"e12\"]] ({e})"
            )
        })?
    } else {
        // one a line, as in a shell: the same checks as JSON after
        Value::Array(
            text.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(|l| Value::Array(words(l).into_iter().map(Value::String).collect()))
                .collect(),
        )
    };
    let Some(items) = v.as_array() else { return Err("the commands go in a list: [[\"find\", \"refund\"]]".into()) };
    if items.is_empty() {
        return Err("no commands in the list".into());
    }
    if items.len() > MOST {
        return Err(format!("{} commands; at most {MOST} in one batch", items.len()));
    }
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let list = item.get("args").unwrap_or(item);
        let args: Option<Vec<String>> = list.as_array().map(|a| {
            a.iter()
                .filter_map(|x| match x {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .collect()
        });
        let Some(mut args) = args.filter(|a| !a.is_empty()) else {
            return Err(format!("command {}: give it as a list of arguments, [\"find\", \"refund\"]", i + 1));
        };
        if args[0] == "pg" {
            args.remove(0);
        }
        match command_args(&args).first().map(String::as_str) {
            None => return Err(format!("command {}: empty", i + 1)),
            Some(name @ ("batch" | "mcp" | "hook" | "sleep")) => {
                return Err(format!("command {}: pg {name} cannot run inside a batch", i + 1));
            }
            _ => {}
        }
        out.push(args);
    }
    Ok(out)
}

/// Match the CLI's global options without parsing a child command or its
/// payload. Return the canonical long name and number of argv slots used.
pub(super) fn global(arg: &str) -> Option<(&'static str, usize)> {
    use clap::CommandFactory;
    static CLI: std::sync::LazyLock<clap::Command> = std::sync::LazyLock::new(super::Cli::command);
    if !arg.starts_with('-') || arg == "--" {
        return None;
    }
    CLI.get_arguments().filter(|a| a.is_global_set()).find_map(|a| {
        let name = a.get_long()?;
        let attached = if let Some(long) = arg.strip_prefix("--") {
            let (flag, value) = long.split_once('=').map_or((long, false), |(f, _)| (f, true));
            if flag != name {
                return None;
            }
            value
        } else {
            !arg[1..].strip_prefix(a.get_short()?)?.is_empty()
        };
        Some((name, if attached || !a.get_action().takes_values() { 1 } else { 2 }))
    })
}

/// The global flags the batch was given, for a command that has none of its own.
fn with_globals(mut c: Vec<String>, globals: &[String]) -> Vec<String> {
    // what follows `--` is the command's own (pg run -- tool --budget 3)
    let own = c.iter().position(|a| a == "--").unwrap_or(c.len());
    let mut add = Vec::new();
    for pair in globals.chunks(2) {
        let own = c[..own].iter().any(|a| global(a).is_some_and(|(name, _)| pair[0].strip_prefix("--") == Some(name)));
        if !own {
            add.extend(pair.iter().cloned());
        }
    }
    // after the subcommand's own arguments a `--` may come (pg run -- cargo
    // test): the flags go first
    add.append(&mut c);
    add
}

/// Both batch and MCP put global flags before the command. Stop at the
/// command itself: a program run by pg may use the same flags.
pub(super) fn command_args(mut args: &[String]) -> &[String] {
    while let Some((_, n)) = args.first().and_then(|a| global(a)) {
        args = args.get(n..).unwrap_or_default();
    }
    args
}

/// pg run passes through the program's exit status, including 1.
pub(super) fn failed(args: &[String], code: i32) -> bool {
    code != 0 && (code != 1 || command_args(args).first().is_some_and(|s| s == "run"))
}

pub(super) fn any_failed(commands: &[Vec<String>], done: &[(i32, String)]) -> bool {
    commands.iter().zip(done).any(|(args, (code, _))| failed(args, *code))
}

/// Whether a command only looks: it may run beside others.
pub fn only_looks(args: &[String]) -> bool {
    let args = command_args(args);
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("find" | "read" | "tree" | "ls" | "skill") => true,
        // the plan and the questions as they are
        Some("steps") => only(rest, &["--all"]),
        _ => false,
    }
}

/// Whether the arguments are only these flags and the global ones.
fn only(rest: &[String], allowed: &[&str]) -> bool {
    let mut args = command_args(rest);
    while let Some(a) = args.first() {
        if !allowed.contains(&a.as_str()) {
            return false;
        }
        args = command_args(&args[1..]);
    }
    true
}

/// Runs the commands: those that only look side by side, the others one at
/// a time in their place. Each one's exit code and output, in order.
pub fn run_all(cwd: &Path, commands: &[Vec<String>]) -> Vec<(i32, String)> {
    let mut out: Vec<Option<(i32, String)>> = vec![None; commands.len()];
    let mut i = 0;
    while i < commands.len() {
        if !only_looks(&commands[i]) {
            out[i] = Some(pg(cwd, &commands[i]));
            i += 1;
            continue;
        }
        let start = i;
        while i < commands.len() && only_looks(&commands[i]) {
            i += 1;
        }
        let group = &commands[start..i];
        let results: Vec<(i32, String)> = std::thread::scope(|s| {
            let handles: Vec<_> = group.iter().map(|c| s.spawn(move || pg(cwd, c))).collect();
            handles.into_iter().map(|h| h.join().unwrap_or((7, "pg stopped".into()))).collect()
        });
        for (k, r) in results.into_iter().enumerate() {
            out[start + k] = Some(r);
        }
    }
    out.into_iter().map(|r| r.unwrap_or((7, String::new()))).collect()
}

/// Each command's answer under a line naming it.
pub fn report(commands: &[Vec<String>], done: &[(i32, String)]) -> String {
    let mut s = String::new();
    for (k, (c, (code, text))) in commands.iter().zip(done).enumerate() {
        // A secret value can be positional, even before the option naming it.
        let shown = if super::private_user_args(c)
            || c.iter().any(|a| matches!(a.split('=').next(), Some("--secret" | "--autonomy-key" | "--user")))
        {
            format!("{} [redacted]", command_args(c).first().map_or("", String::as_str))
        } else {
            c.iter().map(|a| if a.contains(' ') { format!("{a:?}") } else { a.clone() }).collect::<Vec<_>>().join(" ")
        };
        let status = match code {
            0 => String::new(),
            1 if !failed(c, *code) => " (nothing found)".to_string(),
            n => format!(" (failed, exit {n})"),
        };
        if k > 0 {
            s.push('\n');
        }
        s.push_str(&format!("── {}. pg {}{status}\n", k + 1, crate::output::one_line(&shown, 100)));
        if !text.is_empty() {
            s.push_str(text);
            s.push('\n');
        }
    }
    s
}

/// Runs pg itself with these arguments in `cwd`: its exit code and what it
/// printed.
pub fn pg(cwd: &Path, argv: &[String]) -> (i32, String) {
    pg_child(cwd, argv, false)
}

pub(super) fn pg_for_project_mcp(cwd: &Path, argv: &[String]) -> (i32, String) {
    pg_child(cwd, argv, true)
}

/// Bytes of arguments every system takes on a command line (Windows: 32 K
/// characters in all).
const MOST_ON_A_LINE: usize = 24 * 1024;

fn pg_child(cwd: &Path, argv: &[String], project_mcp: bool) -> (i32, String) {
    let Ok(exe) = std::env::current_exe() else { return (7, "pg not found".into()) };
    let mut child = std::process::Command::new(exe);
    if project_mcp {
        child.env(super::personal::PROJECT_MCP, "1");
    }
    // a long text does not fit on a command line: it goes in on stdin
    let long = argv.iter().map(String::len).sum::<usize>() > MOST_ON_A_LINE;
    let run = || -> std::io::Result<std::process::Output> {
        use std::process::Stdio;
        child.current_dir(cwd);
        if !long {
            return child.args(argv).stdin(Stdio::null()).output();
        }
        let mut c = child
            .env(super::ARGS_ON_STDIN, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut input) = c.stdin.take() {
            use std::io::Write;
            input.write_all(serde_json::json!(argv).to_string().as_bytes())?;
        }
        c.wait_with_output()
    };
    let mut run = run;
    match run() {
        Ok(o) => (
            o.status.code().unwrap_or(7),
            format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
                .trim_end()
                .to_string(),
        ),
        Err(e) => (7, format!("pg could not start: {e}")),
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/batch.rs"]
mod tests;
