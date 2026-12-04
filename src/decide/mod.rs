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
pub mod gate;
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
    /// What this run's actions are about (the gate: one thing at a time).
    touched: std::cell::RefCell<std::collections::HashSet<String>>,
    /// The last request's trouble: Later and Key make the queue wait
    /// instead of using up a job's tries.
    pub trouble: std::cell::Cell<Option<TroubleKind>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TroubleKind {
    Key,
    Later,
    Bad,
}

/// What came of a proposal (gate.rs).
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done,
    Dry,
    Asked,
    Left,
    Failed(String),
    /// Decided before: its verdict.
    Known(String),
    /// Nothing to do (no longer applicable), or something else is being
    /// decided about the same thing.
    Moot,
    /// Not now: the second check got no answer, or the day is full.
    Later,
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
        Ok(Some(Tend {
            home,
            project,
            settings,
            key,
            state,
            secrets,
            touched: Default::default(),
            trouble: Default::default(),
        }))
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
                let _ = self.state.set(PAUSE, "");
                self.trouble.set(None);
                Ok(r.answers)
            }
            Err(t) => {
                // the model down or the key refused: no tend for a while
                // (tries are not used up meanwhile, jobs.rs)
                let (kind, wait) = match &t {
                    Trouble::Key(_) => (TroubleKind::Key, 15 * 60),
                    Trouble::Later(_) => (TroubleKind::Later, 5 * 60),
                    Trouble::Bad(_) => (TroubleKind::Bad, 0),
                };
                self.trouble.set(Some(kind));
                if wait > 0 {
                    let _ = self.state.set(PAUSE, &(crate::output::now() + wait).to_string());
                }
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

    /// How sure the model must be to act on a kind of question: learnt
    /// from the user's undos and answers of the last 60 days (gate::learnt).
    pub fn act_for(&self, question: &str) -> f64 {
        gate::learnt(self.settings.act, &store::labels(&self.state, question, crate::output::now() - 60 * 86_400))
    }

    pub fn may(&self, job: &str, source: &str) -> bool {
        self.settings.works(&self.project.name, job, source)
    }

    /// An answer that only informs (a line said, nothing changed): logged.
    pub fn note(&self, job: &str, question: &str, sure: f64, answer: &str, target: &str, status: &str) {
        let _ = store::log(
            &self.state,
            &store::Logged { job, question, model: &self.settings.model, sure, answer, action: "say", target, status },
        );
    }
}

/// While this is in the future, no tend starts (the model was down).
pub const PAUSE: &str = "decide:pause";

/// A question to the user about an action: "Record the decision \"...\"".
pub(crate) fn ask_text(a: &Value) -> String {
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
    if paused(&t.state) {
        return Ok(());
    }
    keep_asks(project, &t.state);
    interrupted(&t.state);
    if t.may("listen", "conversations") {
        talk::listen(&t)?;
    }
    jobs::run_queue(&t)?;
    if jobs::tidy_due(&t) {
        jobs::tidy(&t)?;
    }
    Ok(())
}

fn paused(state: &State) -> bool {
    state.get(PAUSE).and_then(|v| v.parse::<i64>().ok()).is_some_and(|until| until > crate::output::now())
}

/// The questions kept right: one whose action can no longer be done goes
/// (the step was closed meanwhile), one unanswered for `gate::ASK_DAYS`
/// is let go (decided again only on new evidence).
pub fn keep_asks(project: &Project, state: &State) {
    let now = crate::output::now();
    for a in store::open_asks(state) {
        let status = if act::applicable(project, &a.action).is_err() {
            "moot"
        } else if store::asks_before(state, now - gate::ASK_DAYS * 86_400).iter().any(|(id, _)| *id == a.id) {
            "expired"
        } else {
            continue;
        };
        let _ = store::close_ask(state, a.id, status);
        if let Some(fp) = store::verdict_of_ask(state, a.id) {
            let _ = store::mark_verdict(state, &fp, status, None);
        }
    }
}

/// An action pg was stopped in the middle of (its intent written, never
/// finished): said in the brief, not tried again.
fn interrupted(state: &State) {
    let before = crate::output::now() - 120;
    for (fp, _, at) in store::with_status(state, "applying", 0) {
        if at < before {
            let _ = store::mark_verdict(state, &fp, "interrupted", None);
        }
    }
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
    if paused(&state) {
        return;
    }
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
    // a question whose action was done meanwhile is not shown
    keep_asks(project, state);
    if let Some(t) = state.get("decide:trouble").filter(|t| !t.is_empty()) {
        out.push(format!("autonomous mode: {t}"));
    }
    out.extend(talk::flagged_rules(project, state));
    for (job, _) in settings::JOBS {
        if gate::fused(state, job) {
            let l = store::job_labels(state, job, crate::output::now() - 14 * 86_400);
            out.push(format!(
                "autonomous mode: its {job} work only asks for now: {} of the {} things it did in 14 days were taken back",
                l.undone, l.applied
            ));
        }
    }
    for (_, action, _) in store::with_status(state, "interrupted", crate::output::now() - 7 * 86_400) {
        let a: Value = serde_json::from_str(&action).unwrap_or_default();
        out.push(format!(
            "autonomous mode: pg was stopped while it {}: check that it is whole (pg undo cannot take it back)",
            act::describe(&a)
        ));
    }
    out.extend(jobs::skill_lines(state));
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
        let mut shown: Vec<String> = asks.iter().take(4).map(|a| format!("p{}. {}", a.id, a.text)).collect();
        if asks.len() > 4 {
            shown.push(format!("and {} more: pg setup --autonomy status lists them", asks.len() - 4));
        }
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
    let _ = home;
    let Some(ask) = store::open_asks(&state).into_iter().find(|a| a.id == id) else {
        anyhow::bail!("no open question p{id} (the brief lists them)");
    };
    let fp = store::verdict_of_ask(&state, id);
    let mark = |status: &str, by: Option<&str>| {
        if let Some(fp) = &fp {
            let _ = store::mark_verdict(&state, fp, status, by);
        }
    };
    // asked a while ago: the step may have been closed meanwhile
    if let Err(why) = act::applicable(project, &ask.action) {
        store::close_ask(&state, id, "moot")?;
        mark("moot", None);
        return Ok(format!("ok p{id}: nothing left to do ({why})"));
    }
    store::answer(&state, id, yes)?;
    let logged = |status: &str| {
        let _ = store::log(
            &state,
            &store::Logged {
                job: "answer",
                question: ask.action["question"].as_str().unwrap_or(""),
                model: "",
                sure: 0.0,
                answer: if yes { "yes" } else { "no" },
                action: ask.action["op"].as_str().unwrap_or(""),
                target: &act::describe(&ask.action),
                status,
            },
        );
    };
    if !yes {
        mark("refused", Some("answer"));
        logged("refused");
        return Ok(format!("ok p{id}: left as it is, and not asked again"));
    }
    act::apply(project, &ask.action)?;
    mark("applied", Some("answer"));
    logged("applied");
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
