//! Paragma's autonomous mode: a decision model (no text written, only
//! probabilities) does the upkeep agents forget, through pg's own small
//! actions (act.rs).
//!
//! It runs in short background jobs, never as a server nor on a timer:
//! `pg tend` starts after the commands agents call and after hooks, does
//! what waits, and ends. What it reads (conversation files, the queue) stays on disk, so
//! nothing is lost while it does not run; it goes on from where it was.
//!
//! How sure the model is decides what happens (settings.rs): at or above
//! `act` pg does it (logged, `pg undo` takes it back), between `ask` and
//! `act` it asks (the brief lists the question, `pg write --answer p<n>
//! yes|no` answers), below it nothing. In dry mode it only logs.

pub mod act;
pub mod context;
pub mod jobs;
pub mod provider;
pub mod questions;
pub mod settings;
pub mod store;
pub mod talk;

use crate::project::{Home, Project};
use crate::state::State;
use anyhow::Result;
use provider::{Answer, Question, Trouble};
use serde_json::Value;
use settings::{Mode, Settings};

/// A tend for the same project starts at most this often (seconds).
pub const EVERY: i64 = 20;

/// What a job needs.
pub struct Tend<'a> {
    pub home: &'a Home,
    pub project: &'a Project,
    pub settings: Settings,
    pub key: String,
    pub state: State,
    /// The values that must never be sent.
    secrets: Vec<String>,
}

/// What came of one answer.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done,
    Dry,
    Asked,
    Left,
    Failed(String),
}

impl<'a> Tend<'a> {
    pub fn new(home: &'a Home, project: &'a Project) -> Result<Option<Tend<'a>>> {
        let settings = Settings::load(home);
        if settings.mode == Mode::Off || settings.projects_off.contains(&project.name) {
            return Ok(None);
        }
        let state = State::open(project)?;
        let Some(key) = settings::key(home, settings.key_var()) else {
            let _ =
                state.set("decide:trouble", &format!("no key: pg setup --autonomy-key <key> ({})", settings.key_var()));
            return Ok(None);
        };
        store::ensure(&state)?;
        let secrets = settings::secret_values(home, Some(project));
        Ok(Some(Tend { home, project, settings, key, state, secrets }))
    }

    /// Text the model may see: secrets masked.
    pub fn clean(&self, text: &str) -> String {
        let (mut t, _) = crate::record::secrets::mask(text);
        for s in &self.secrets {
            t = t.replace(s.as_str(), "[secret]");
        }
        t
    }

    /// Asks; the answers, or why not (a key problem is kept for the brief).
    pub fn ask(
        &self,
        input: &str,
        questions: &[Question],
    ) -> Result<std::collections::HashMap<String, Answer>, Trouble> {
        let input = self.clean(input);
        match provider::ask(&self.settings, &self.key, &input, questions) {
            Ok(r) => {
                let day = format!("decide:tokens:{}", crate::output::date(crate::output::now()));
                let had = self.state.get(&day).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let _ = self.state.set(&day, &(had + r.tokens).to_string());
                let _ = self.state.set("decide:trouble", "");
                let _ = self.state.set("decide:last", &crate::output::now().to_string());
                Ok(r.answers)
            }
            Err(t) => {
                let said = match &t {
                    Trouble::Key(e) => format!("the key was refused ({e}): pg setup --autonomy-key <key>"),
                    Trouble::Later(e) => format!("the model did not answer, tried again later ({e})"),
                    Trouble::Bad(e) => format!("a request was refused ({e})"),
                };
                let _ = self.state.set("decide:trouble", &said);
                Err(t)
            }
        }
    }

    /// How sure the model must be to act on a question: higher when the
    /// user took back one in five of what it did lately.
    pub fn act_for(&self, question: &str) -> f64 {
        let (applied, undone) = store::undone(&self.state, question);
        if applied >= 5 && undone * 5 >= applied { self.settings.act.max(0.97) } else { self.settings.act }
    }

    pub fn may(&self, job: &str, source: &str) -> bool {
        self.settings.works(&self.project.name, job, source)
    }

    /// What pg does with an answer about an action: does it, asks, or
    /// leaves it, as sure as the model is; logged either way.
    pub fn decide(
        &self,
        job: &str,
        question: &str,
        sure: f64,
        answer: &str,
        action: &Value,
        conversation: &str,
    ) -> Outcome {
        let target = act::describe(action);
        let mut action = action.clone();
        action["question"] = Value::String(question.to_string());
        let action = &action;
        let (outcome, status) = if sure >= self.act_for(question) {
            if self.settings.mode == Mode::Dry {
                (Outcome::Dry, "dry")
            } else {
                match act::apply(self.project, action) {
                    Ok(_) => (Outcome::Done, "applied"),
                    Err(e) => (Outcome::Failed(e.to_string()), "failed"),
                }
            }
        } else if sure >= self.settings.ask {
            let text = format!("{}?", ask_text(action));
            let _ = store::ask(&self.state, conversation, &text, action);
            (Outcome::Asked, "asked")
        } else {
            (Outcome::Left, "left")
        };
        let _ = store::log(
            &self.state,
            &store::Logged {
                job,
                question,
                model: &self.settings.model,
                sure,
                answer,
                action: action["op"].as_str().unwrap_or(""),
                target: &target,
                status,
            },
        );
        outcome
    }

    /// An answer that only informs (a line said, nothing changed): logged.
    pub fn note(&self, job: &str, question: &str, sure: f64, answer: &str, target: &str, status: &str) {
        let _ = store::log(
            &self.state,
            &store::Logged { job, question, model: &self.settings.model, sure, answer, action: "say", target, status },
        );
    }
}

/// A question to the user about an action: "Record the decision \"...\"".
fn ask_text(a: &Value) -> String {
    let d = act::describe(a);
    // "recorded the rule ..." -> "record the rule ..."
    let mut words = d.splitn(2, ' ');
    let verb = words.next().unwrap_or("");
    let rest = words.next().unwrap_or("");
    let base = match verb {
        "recorded" => "record",
        "added" => "add",
        "wrote" => "write",
        "marked" => "mark",
        "moved" => "move",
        "archived" => "archive",
        "ticked" => "tick",
        other => other,
    };
    let mut t = format!("{base} {rest}");
    if let Some(c) = t.get_mut(0..1) {
        c.make_ascii_uppercase();
    }
    t
}

/// The background job: what waits, done; the conversations read on from
/// where they were; the day's tidying when due.
pub fn tend(home: &Home, project: &Project) -> Result<()> {
    let lock_path = project.meta_dir().join("decide.lock");
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path)?;
    if lock.try_lock().is_err() {
        return Ok(()); // another tend is at it
    }
    let Some(t) = Tend::new(home, project)? else { return Ok(()) };
    if t.may("listen", "conversations") {
        talk::listen(&t)?;
    }
    jobs::run_queue(&t)?;
    if jobs::tidy_due(&t) {
        jobs::tidy(&t)?;
    }
    Ok(())
}

/// After a command: a tend in the background, when the mode is on and the
/// last one was a while ago (`PARAGMA_AUTONOMY=now`: at once, here).
pub fn start(home: &Home, project: &Project) {
    let settings = Settings::load(home);
    if settings.mode == Mode::Off {
        return;
    }
    // at once, here: tests, and measuring dry mode (PARAGMA_TEND_INLINE)
    if settings.mode == Mode::Now || std::env::var_os("PARAGMA_TEND_INLINE").is_some() {
        let _ = tend(home, project);
        return;
    }
    let Ok(state) = State::open(project) else { return };
    let now = crate::output::now();
    let last = state.get("decide:started").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let waiting = store::count_waiting(&state) > 0;
    if now - last < EVERY && !waiting {
        return;
    }
    if now - last < 3 {
        return;
    }
    let _ = state.set("decide:started", &now.to_string());
    let Ok(exe) = std::env::current_exe() else { return };
    let mut c = std::process::Command::new(exe);
    c.args(["-p", &project.name, "tend"])
        .env("PARAGMA_HOME", &home.root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _ = crate::sync::detach(&mut c);
}

/// Work for the model, from a command (a write, a failing run): queued,
/// done by the next tend. Nothing when the mode is off.
pub fn queue(home: &Home, project: &Project, job: &str, payload: Value) {
    if Settings::load(home).mode == Mode::Off {
        return;
    }
    if let Ok(state) = State::open(project) {
        let _ = store::queue(&state, job, &payload);
    }
}

/// Lines for the brief: what pg asks, what it could not do.
pub fn brief_lines(home: &Home, project: &Project, state: &State) -> Vec<String> {
    let settings = Settings::load(home);
    if settings.mode == Mode::Off {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(t) = state.get("decide:trouble").filter(|t| !t.is_empty()) {
        out.push(format!("autonomous mode: {t}"));
    }
    out.extend(talk::flagged_rules(project, state));
    if let Some(next) = state.get("decide:next").filter(|n| !n.is_empty()) {
        let plan_note =
            crate::project::files::read_text(&project.note_file(crate::project::plan::FILE)).unwrap_or_default();
        let note = crate::note::Note::parse(&plan_note);
        if let Some(n) = crate::project::plan::steps(&note).iter().position(|s| s.open() && s.text == next) {
            out.push(format!(
                "next, going by the last handoffs: step {}. {}",
                n + 1,
                crate::output::one_line(&next, 100)
            ));
        }
    }
    let asks = store::open_asks(state);
    if !asks.is_empty() {
        let shown: Vec<String> = asks.iter().take(4).map(|a| format!("p{}. {}", a.id, a.text)).collect();
        out.push(format!(
            "pg is not sure and asks: answer it yourself when the work shows it (a step done, which record holds), \
             the user only when it is their choice (pg write --answer p<n> yes|no):\n{}",
            shown.iter().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")
        ));
    }
    out
}

/// The user's (or the agent's) answer to a question pg asked.
pub fn answer(home: &Home, project: &Project, id: i64, yes: bool) -> Result<String> {
    let state = State::open(project)?;
    let Some(ask) = store::answer(&state, id, yes)? else {
        anyhow::bail!("no open question p{id} (the brief lists them)");
    };
    let _ = home;
    if !yes {
        return Ok(format!("ok p{id}: left as it is",));
    }
    act::apply(project, &ask.action)?;
    Ok(format!("ok p{id}: {}", act::describe(&ask.action)))
}

/// 0.7.0 put `pg tend --all` in the system's scheduler (every 15 minutes)
/// when the mode was turned on; the user did not want a timer: taken out
/// once, when a newer pg first runs (upgrade/). Nothing when it is not there.
pub fn remove_timer() {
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
