//! A window for a key: the agent names it, the user pastes it, and the
//! agent never sees the value. `pg write --secret "Soloist Api"` without a
//! value opens a terminal window of its own with the banner, the file and
//! the name it is kept under. What is pasted is not shown, only its length.
//! The agent hears "kept" or "given up", and nothing else.
//!
//! The window is a second pg (`pg key-window`) in a terminal of this
//! computer. The two share one small file in the project's `.pg` folder,
//! which holds only that word, never the value.

use super::screen;
use super::setup::Style;
use super::{Context, NOT_FOUND, USAGE, fail};
use crate::project::{Project, env};
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(clap::Args)]
pub struct Args {
    title: String,
    /// What it is for
    #[arg(long, default_value = "")]
    about: String,
    /// Where the answer goes
    #[arg(long)]
    answer: Option<PathBuf>,
}

/// How long the agent's command waits for the window: agents stop a
/// command after two minutes.
const WAIT: Duration = Duration::from_secs(100);
/// A terminal that cannot open ends at once with an error.
#[cfg(all(unix, not(target_os = "macos")))]
const OPENS: Duration = Duration::from_secs(3);

/// Runs `then` with the terminal's echo off from the start: a value pasted
/// before the window is drawn does not show.
pub fn unseen(then: impl FnOnce() -> Result<()>) -> Result<()> {
    use ratatui::crossterm::terminal;
    use std::io::IsTerminal;
    let hidden = std::io::stdin().is_terminal() && terminal::enable_raw_mode().is_ok();
    let done = then();
    if hidden {
        let _ = terminal::disable_raw_mode();
    }
    done
}

/// The file a window keeps locked while it is open.
fn open_mark(answer: &Path) -> PathBuf {
    answer.with_extension("open")
}

/// Whether the window was opened and is closed again.
fn closed(answer: &Path) -> bool {
    std::fs::OpenOptions::new().write(true).open(open_mark(answer)).is_ok_and(|f| f.try_lock().is_ok())
}

/// Asks for a key without a value given: here when a person typed the
/// command in a terminal, in a window of its own when an agent did.
pub fn ask(cx: &Context, title: &str, about: &str) -> Result<()> {
    use std::io::IsTerminal;
    let project = cx.need_project()?;
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        return here(project, &cx.code_dirs(project), title, about, None);
    }
    let dir = project.meta_dir().join("key-windows");
    std::fs::create_dir_all(&dir)?;
    let answer = dir.join(format!("{}-{}", crate::output::now(), std::process::id()));
    let mut args = vec!["-p".to_string(), project.name.clone(), "key-window".into(), title.to_string()];
    if !about.trim().is_empty() {
        args.extend(["--about".into(), about.trim().to_string()]);
    }
    let by_hand = format!("pg -p {} write --secret {title:?}", project.name);
    args.extend(["--answer".into(), answer.to_string_lossy().into_owned()]);
    if !open_window(&std::env::current_exe()?, &args, &answer) {
        return Err(fail(
            NOT_FOUND,
            format!("no window could be opened here. Ask the user to run this in their own terminal: {by_hand}"),
        ));
    }
    let start = Instant::now();
    let said = loop {
        // looked at before the answer: a window that answered closes after it
        let gone = closed(&answer);
        if let Some(said) = std::fs::read_to_string(&answer).ok().filter(|t| t.ends_with('\n')) {
            let _ = std::fs::remove_file(&answer);
            let _ = std::fs::remove_file(open_mark(&answer));
            break said.trim().to_string();
        }
        if gone {
            let _ = std::fs::remove_file(open_mark(&answer));
            break "given-up".into();
        }
        if start.elapsed() > WAIT {
            println!(
                "a window waits for the user to paste {title}; nothing is kept yet. When they are done, pg find {title:?} names it"
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    };
    match said.split_once(' ') {
        Some(("kept", name)) => println!("ok {title} kept: use ${name} in pg run (pg run -- <command with ${name}>)"),
        _ => println!("{title}: the user gave up, nothing was kept"),
    }
    Ok(())
}

/// The window itself.
pub fn run(cx: &Context, a: Args) -> Result<()> {
    {
        let project = cx.need_project()?;
        here(project, &cx.code_dirs(project), &a.title, &a.about, a.answer.as_deref())
    }
}

fn here(project: &Project, folders: &[PathBuf], title: &str, about: &str, answer: Option<&Path>) -> Result<()> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err(fail(USAGE, "a secret needs a title: pg write --secret \"Npm Api\""));
    }
    // held until this pg ends, however the window is closed
    let _open = answer.and_then(|a| {
        let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(open_mark(a)).ok()?;
        f.try_lock().ok()?;
        Some(f)
    });
    let kept = prompt(project, folders, &title, about);
    if let Some(file) = answer {
        let said = match &kept {
            Ok(Some(name)) => format!("kept {name}\n"),
            _ => "given-up\n".to_string(),
        };
        let _ = std::fs::write(file, said);
    }
    if let Some(name) = kept? {
        println!("\r\n  ok ${name} is in {}", file_name(project));
    }
    Ok(())
}

fn file_name(project: &Project) -> String {
    env::path(project).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()
}

/// What is wrong with a value, if anything; the value as it is kept.
fn check(name: &str, typed: &str) -> (String, Option<&'static str>) {
    let mut value = typed.trim().to_string();
    // a whole line of an env file pasted: its value
    if let Some(rest) = value.strip_prefix("export ").unwrap_or(&value).strip_prefix(&format!("{name}=")) {
        value = rest.trim().trim_matches(['"', '\'']).to_string();
    }
    let odd = if value.is_empty() {
        Some("nothing was pasted yet")
    } else if value.contains(char::is_whitespace) {
        Some("it holds a space or a line break, which keys seldom do")
    } else {
        None
    };
    (value, odd)
}

/// Shows the window and reads the key: the variable's name, or None when
/// the user gave up.
fn prompt(project: &Project, folders: &[PathBuf], title: &str, about: &str) -> Result<Option<String>> {
    use ratatui::crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyModifiers};
    use ratatui::crossterm::{execute, terminal};
    let there = env::everywhere(project, folders)
        .into_iter()
        .find(|s| s.title.eq_ignore_ascii_case(title) || s.name == env::var_name(title));
    let name = there.as_ref().map_or_else(|| env::var_name(title), |s| s.name.clone());
    crate::terminal::enable_colours();
    terminal::enable_raw_mode()?;
    let _ = execute!(std::io::stdout(), terminal::EnterAlternateScreen, EnableBracketedPaste);
    let style = Style::new();
    let mut typed = String::new();
    let mut note = String::new();
    let mut sure = false;
    let result = loop {
        let width = terminal::size().map_or(80, |(w, _)| usize::from(w));
        if let Err(e) = screen::draw(&view(&style, width, project, title, about, &name, there.is_some(), &typed, &note))
        {
            break Err(e);
        }
        match event::read() {
            Ok(Event::Paste(t)) => {
                typed.push_str(&t);
                (note, sure) = (String::new(), false);
            }
            Ok(Event::Key(k)) if k.is_press() || k.is_repeat() => match k.code {
                KeyCode::Esc => break Ok(None),
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break Ok(None),
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => typed.clear(),
                KeyCode::Backspace => {
                    typed.pop();
                    (note, sure) = (String::new(), false);
                }
                KeyCode::Enter => {
                    let (value, odd) = check(&name, &typed);
                    if value.is_empty() {
                        note = "nothing was pasted yet".into();
                    } else if let Some(odd) = odd.filter(|_| !sure) {
                        (note, sure) = (format!("{odd}. Enter keeps it all the same"), true);
                    } else if there.is_some() && !sure {
                        (note, sure) = (format!("{title} has a value already. Enter replaces it"), true);
                    } else {
                        break env::keep(project, folders, title, &value).and_then(|(s, new, _)| {
                            crate::state::State::open(project)?
                                .record(crate::state::journal::Did::Secret { title: s.title.clone(), new })?;
                            Ok(Some(s.name))
                        });
                    }
                }
                KeyCode::Char(c) => {
                    typed.push(c);
                    (note, sure) = (String::new(), false);
                }
                _ => {}
            },
            Ok(_) => {}
            Err(e) => break Err(e.into()),
        }
    };
    let _ = execute!(std::io::stdout(), DisableBracketedPaste, terminal::LeaveAlternateScreen);
    let _ = terminal::disable_raw_mode();
    result
}

#[allow(clippy::too_many_arguments)]
fn view(
    st: &Style,
    width: usize,
    project: &Project,
    title: &str,
    about: &str,
    name: &str,
    replaces: bool,
    typed: &str,
    note: &str,
) -> String {
    let mut out = String::new();
    screen::banner(&mut out, width, st, "a key for your project");
    out.push_str(&format!("  {}  {}\n", st.bold(&file_name(project)), st.accent(name)));
    out.push_str(&format!("  {title} will be kept in {} as {name}.\n", file_name(project)));
    if !about.trim().is_empty() {
        out.push_str(&format!("  {}\n", st.dim(&crate::output::one_line(about, 200))));
    }
    if replaces {
        out.push_str(&format!("  {}\n", st.dim("It has a value already; a new one takes its place.")));
    }
    let n = typed.trim().chars().count();
    let shown = match n {
        0 => st.dim("paste it here"),
        _ => format!("{} {}", "•".repeat(n.min(24)), st.dim(&format!("{n} characters"))),
    };
    out.push_str(&format!("\n  {} {shown}\n\n", st.accent("›")));
    out.push_str(&format!("  {}\n\n", if note.is_empty() { String::new() } else { st.accent(note) }));
    out.push_str(&format!("  {}\n", st.dim("Enter keep   Esc give up")));
    out.push_str(&format!("  {}\n", st.dim("Your agent does not see the value.")));
    out
}

/// The terminals pg can open, with what goes before the command.
#[cfg(all(unix, not(target_os = "macos")))]
const TERMINALS: &[(&str, &[&str])] = &[
    ("xdg-terminal-exec", &[]),
    ("konsole", &["--hide-menubar", "--hide-tabbar", "-e"]),
    ("gnome-terminal", &["--wait", "--"]),
    ("ptyxis", &["--"]),
    ("kgx", &["-e"]),
    ("ghostty", &["-e"]),
    ("kitty", &[]),
    ("wezterm", &["start", "--"]),
    ("alacritty", &["-e"]),
    ("foot", &[]),
    ("xfce4-terminal", &["--disable-server", "-x"]),
    ("tilix", &["-e"]),
    ("x-terminal-emulator", &["-e"]),
    ("xterm", &["-e"]),
];

/// Opens a terminal window that runs pg; false when none opens here.
#[cfg(all(unix, not(target_os = "macos")))]
fn open_window(pg: &Path, args: &[String], answer: &Path) -> bool {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if set("SSH_CONNECTION") || !(set("DISPLAY") || set("WAYLAND_DISPLAY")) {
        return false;
    }
    for (terminal, before) in TERMINALS {
        let Some(path) = crate::agents::which(terminal) else { continue };
        let mut c = Command::new(path);
        c.args(*before)
            .arg(pg)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        use std::os::unix::process::CommandExt;
        c.process_group(0);
        let Ok(mut child) = c.spawn() else { continue };
        let start = Instant::now();
        while start.elapsed() < OPENS {
            match child.try_wait() {
                // ended at once with an error and no answer: the next one
                Ok(Some(status)) if !status.success() && !answer.exists() => break,
                Ok(Some(_)) => return true,
                _ => std::thread::sleep(Duration::from_millis(100)),
            }
        }
        if child.try_wait().is_ok_and(|s| s.is_none_or(|s| s.success())) {
            return true;
        }
    }
    false
}

/// Terminal opens a file ending in .command and runs it.
#[cfg(target_os = "macos")]
fn open_window(pg: &Path, args: &[String], answer: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return false;
    }
    let quoted = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let script = answer.with_extension("command");
    let line: Vec<String> =
        std::iter::once(quoted(&pg.to_string_lossy())).chain(args.iter().map(|a| quoted(a))).collect();
    let home =
        std::env::var("PARAGMA_HOME").map(|h| format!("export PARAGMA_HOME={}\n", quoted(&h))).unwrap_or_default();
    let text = format!("#!/bin/sh\nrm -f \"$0\"\n{home}{}\nexit\n", line.join(" "));
    std::fs::write(&script, text).is_ok()
        && std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).is_ok()
        && Command::new("open")
            .args(["-a", "Terminal"])
            .arg(&script)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

/// A console program started with a console of its own gets a window.
#[cfg(windows)]
fn open_window(pg: &Path, args: &[String], _answer: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return false;
    }
    Command::new(pg).args(args).creation_flags(CREATE_NEW_CONSOLE).spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_value_is_cleaned_and_odd_ones_are_named() {
        assert_eq!(check("NPM_API", "  npm_abc123\n"), ("npm_abc123".into(), None));
        assert_eq!(check("NPM_API", "NPM_API=\"npm_abc123\""), ("npm_abc123".into(), None));
        assert_eq!(check("NPM_API", "export NPM_API=npm_abc123"), ("npm_abc123".into(), None));
        assert!(check("NPM_API", " \n").1.is_some_and(|w| w.contains("nothing")));
        assert!(check("NPM_API", "two words").1.is_some_and(|w| w.contains("space")));
    }

    #[test]
    fn the_window_never_shows_the_value() {
        let d = tempfile::tempdir().unwrap();
        let home = crate::project::Home { root: d.path().join("home") };
        let project = home.create_project("shop").unwrap();
        let v = view(
            &Style::plain(),
            100,
            &project,
            "Soloist Api",
            "for the narration",
            "SOLOIST_API",
            true,
            "sk-secret-value",
            "",
        );
        assert!(v.contains("shop.env") && v.contains("SOLOIST_API") && v.contains("15 characters"), "{v}");
        assert!(v.contains("for the narration") && v.contains("has a value already"), "{v}");
        assert!(!v.contains("sk-") && !v.contains("secret-value"), "{v}");
    }
}
