//! Paragma's autonomous mode: a decision model (no text written, only
//! probabilities) does the upkeep agents forget, through pg's own small
//! actions (act.rs).
//!
//! It runs in short background jobs, never as a server nor on a timer:
//! `pg tend` starts after the commands agents call and after hooks, does
//! what waits, and ends. The queue remains on disk across runs. This background work
//! does not open agent history or capture prompts.
//!
//! How sure the model is decides what happens (settings.rs): at or above
//! `act` pg does it (logged, `pg undo` takes it back), between `ask` and
//! `act` it asks (the brief lists the question, `pg write --answer p<n>
//! yes|no` answers), below it nothing. In dry mode it only logs.

pub mod act;
pub mod discovery;
pub mod gate;
pub mod jobs;
pub mod provider;
pub mod questions;
pub mod settings;
pub mod store;
pub mod talk;
pub mod upkeep;

use crate::project::{Home, Project};
use crate::state::State;
use anyhow::Result;
use provider::{Answer, Question, Trouble};
use serde_json::Value;
use settings::{Mode, Settings};

/// Status can read its own aggregate meter without exposing the internal
/// account-matching helper or contacting the provider.
pub(crate) fn decision_metrics(state: &State, provider: &str, key: &str) -> Vec<store::Meter> {
    store::meters(state, &discovery::scope(provider, key))
}

/// A tend for the same project starts at most this often (seconds).
pub const EVERY: i64 = 20;

/// What a job needs.
pub struct Tend<'a> {
    pub home: &'a Home,
    pub project: &'a Project,
    pub settings: Settings,
    pub key: String,
    pub state: State,
    /// The resolved worker is pinned for one tend. Several answers can
    /// support one action, and must not mix model versions.
    worker: std::cell::OnceCell<String>,
    /// The values that must never be sent.
    secrets: Vec<String>,
    /// What this run's actions are about (the gate: one thing at a time).
    touched: std::cell::RefCell<std::collections::HashSet<String>>,
    /// The last request's trouble: Later and Key make the queue wait
    /// instead of using up a job's tries.
    pub trouble: std::cell::Cell<Option<TroubleKind>>,
    /// Actions waiting for the action reviewer (layered orchestration).
    staged: std::cell::RefCell<Vec<gate::Staged>>,
    /// Actions of each kind in this run (the burst guard).
    bursts: std::cell::RefCell<std::collections::HashMap<String, usize>>,
    /// The steps other conversations took: (step, conversation).
    taken: std::cell::RefCell<Option<Vec<(String, String)>>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TroubleKind {
    Key,
    Later,
    Bad,
}

enum Request {
    Work,
    Fresh,
    Review,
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
    /// Waiting for a second look on another day.
    Pending,
    /// Waiting for the action reviewer at the end of the run.
    Staged,
    /// A step pg thinks may be done, waiting for evidence (nothing asked).
    Maybe,
}

impl<'a> Tend<'a> {
    pub fn new(home: &'a Home, project: &'a Project) -> Result<Option<Tend<'a>>> {
        let (settings, key) = Settings::decision_binding(home)?;
        if settings.mode == Mode::Off || settings.projects_off.contains(&project.name) {
            return Ok(None);
        }
        let state = State::open(project)?;
        let Some(key) = key else {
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
            worker: Default::default(),
            secrets,
            touched: Default::default(),
            trouble: Default::default(),
            staged: Default::default(),
            bursts: Default::default(),
            taken: Default::default(),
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
        self.ask_as(&self.settings, input, questions, Request::Work)
    }

    /// Asks the model anew, never from the answers kept (the weekly test).
    pub fn ask_fresh(
        &self,
        input: &str,
        questions: &[Question],
    ) -> Result<std::collections::HashMap<String, Answer>, Trouble> {
        self.ask_as(&self.settings, input, questions, Request::Fresh)
    }

    fn worker_model(&self) -> &str {
        self.worker.get().map(String::as_str).unwrap_or(&self.settings.model)
    }

    fn calibration(&self, job: &str, op: &str) -> String {
        let Some(model) = self.worker.get().filter(|id| discovery::concrete(id)) else {
            return String::new();
        };
        gate::hash(&format!(
            "{:?}",
            (
                "calibration-v1",
                questions::VERSION,
                discovery::scope(&self.settings.provider, &self.key),
                model,
                job,
                op,
            )
        ))
    }

    /// Recheck before an outbound decision request and before applying
    /// one that arrived while the owner was editing Settings.
    fn current_decision_policy(&self) -> bool {
        Settings::decision_binding(self.home).is_ok_and(|(current, key)| {
            self.settings.same_decision_policy(&current) && key.as_deref() == Some(self.key.as_str())
        })
    }

    fn ask_as(
        &self,
        settings: &Settings,
        input: &str,
        questions: &[Question],
        request: Request,
    ) -> Result<std::collections::HashMap<String, Answer>, Trouble> {
        if questions.is_empty() {
            return Ok(Default::default());
        }
        if settings.provider != self.settings.provider || !self.current_decision_policy() {
            self.trouble.set(Some(TroubleKind::Later));
            return Err(Trouble::PolicyChanged);
        }
        let provider_key = &self.key;
        let input = self.clean(input);
        let pinned = (!matches!(request, Request::Review) && settings.model == "auto")
            .then(|| self.worker.get().filter(|id| discovery::concrete(id)))
            .flatten()
            .map(|model| Settings { model: model.clone(), ..settings.clone() });
        let settings = pinned.as_ref().unwrap_or(settings);
        let cache_key = |model: &str| {
            gate::hash(&format!(
                "{}:{}:{}",
                discovery::scope(&settings.provider, provider_key),
                questions::VERSION,
                provider::body(model, &input, questions)
            ))
        };
        let kept = matches!(request, Request::Work);
        if kept
            && let Some(model) = discovery::known(self.home, settings, provider_key)
            && let Some(kept) = store::cached(&self.state, &cache_key(&model), crate::output::now() - 3 * 86_400)
            && let Ok(v) = serde_json::from_str::<Value>(&kept)
        {
            let r = provider::parse(&v, questions);
            if r.answers.len() == questions.len() {
                let _ = self.worker.set(model);
                return Ok(r.answers);
            }
        }
        if paused(&self.state) {
            self.trouble.set(Some(TroubleKind::Later));
            return Err(Trouble::Later("provider paused".into()));
        }
        let before_request = || self.before_decision_request();
        let scope = discovery::scope(&settings.provider, provider_key);
        let verified = |id: &str, reply: &provider::Reply| self.record_reply(&scope, id, "verification", reply);
        let work = discovery::Use::Work(discovery::WorkUse { before_request: &before_request, verified: &verified });
        match discovery::ask(self.home, settings, provider_key, &input, questions, 60, work) {
            Ok((model, r)) => {
                let role = match request {
                    Request::Work => "worker",
                    Request::Fresh => "calibration",
                    Request::Review => "reviewer",
                };
                self.record_reply(&scope, &model, role, &r)?;
                if !self.current_decision_policy() {
                    self.trouble.set(Some(TroubleKind::Later));
                    return Err(Trouble::PolicyChanged);
                }
                if !matches!(request, Request::Review) {
                    let _ = self.worker.set(model.clone());
                }
                let _ = self.state.set("decide:trouble", "");
                let _ = self.state.set("decide:last", &crate::output::now().to_string());
                let _ = self.state.set(PAUSE, "");
                self.trouble.set(None);
                if kept {
                    let _ =
                        store::cache(&self.state, &cache_key(&model), &provider::answers_json(&r.answers).to_string());
                }
                Ok(r.answers)
            }
            Err(t @ (Trouble::PolicyChanged | Trouble::Budget)) => {
                self.trouble.set(Some(TroubleKind::Later));
                Err(t)
            }
            Err(t) => {
                // the model down or the key refused: no tend for a while
                // (tries are not used up meanwhile, jobs.rs)
                let (kind, wait) = match &t {
                    Trouble::Key(_) => (TroubleKind::Key, 15 * 60),
                    Trouble::Later(_) | Trouble::Model(_) => (TroubleKind::Later, 5 * 60),
                    Trouble::Bad(_) => (TroubleKind::Bad, 0),
                    Trouble::PolicyChanged | Trouble::Budget => unreachable!("handled before provider backoff"),
                };
                self.trouble.set(Some(kind));
                if wait > 0 {
                    let _ = self.state.set(PAUSE, &(crate::output::now() + wait).to_string());
                }
                let said = match &t {
                    Trouble::Key(e) => format!("the key was refused ({e}): pg setup --autonomy-key <key>"),
                    Trouble::Later(e) => format!("the model did not answer, tried again later ({e})"),
                    Trouble::Bad(e) => format!("a request was refused ({e})"),
                    Trouble::Model(e) => format!("model unavailable: {e}"),
                    Trouble::PolicyChanged | Trouble::Budget => unreachable!("handled before provider backoff"),
                };
                let _ = self.state.set("decide:trouble", &said);
                Err(t)
            }
        }
    }

    fn before_decision_request(&self) -> Result<(), Trouble> {
        if !self.current_decision_policy() {
            return Err(Trouble::PolicyChanged);
        }
        let day = format!("decide:tokens:{}", crate::output::date(crate::output::now()));
        if let Some(cap) = self.settings.token_cap
            && self.state.get(&day).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) >= cap
        {
            let _ =
                self.state.set("decide:trouble", &format!("the day's cap of {cap} tokens is reached (--token-cap)"));
            return Err(Trouble::Budget);
        }
        Ok(())
    }

    fn record_reply(&self, scope: &str, model: &str, role: &str, reply: &provider::Reply) -> Result<(), Trouble> {
        let day = format!("decide:tokens:{}", crate::output::date(crate::output::now()));
        // Atomic update; a successful verification counts even if it
        // exhausts the budget and the project request is not sent.
        self.state
            .conn()
            .execute(
                "INSERT INTO meta(key,value) VALUES (?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=CAST(value AS INTEGER)+?2",
                rusqlite::params![day, reply.tokens.min(i64::MAX as u64) as i64],
            )
            .map_err(|_| Trouble::Later("cannot record decision usage".into()))?;
        let _ = store::observe_reply(&self.state, scope, model, role, reply.tokens, reply.ms);
        Ok(())
    }

    /// How sure the model must be to act on a kind of question and action:
    /// from what the action costs when wrong, then from the labels (how
    /// often it was right when it said that much: gate::calibrated, at
    /// most 0.2 under the action's own line), else from the undos and
    /// answers (gate::learnt).
    fn act_for(&self, question: &str, op: &str, scope: &str) -> f64 {
        let base = self.settings.base_line(op);
        let now = crate::output::now();
        let samples = store::samples(&self.state, question, scope, now - 90 * 86_400);
        gate::calibrated(&samples)
            .map(|c| c.max(((base - 0.2) * 100.0).round() / 100.0))
            .unwrap_or_else(|| gate::learnt(base, &store::labels(&self.state, question, scope, now - 60 * 86_400)))
    }

    pub fn may(&self, job: &str, source: &str) -> bool {
        self.settings.works(&self.project.name, job, source)
    }

    /// An answer that only informs (a line said, nothing changed): logged.
    pub fn note(&self, job: &str, question: &str, sure: f64, answer: &str, target: &str, status: &str) {
        let _ = store::log(
            &self.state,
            &store::Logged { job, question, model: self.worker_model(), sure, answer, action: "say", target, status },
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
        "opened" => "open",
        other => other,
    };
    let mut t = format!("{base} {rest}");
    if let Some(c) = t.get_mut(0..1) {
        c.make_ascii_uppercase();
    }
    t
}

/// The background job processes explicitly queued work and the day's tidying.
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
    t.resume_reviews()?;
    t.review()?; // finish interrupted work before making any new proposals
    if paused(&t.state) {
        return Ok(());
    }
    if !paused(&t.state) {
        jobs::run_queue(&t)?;
    }
    if !paused(&t.state) && t.may("code", "code") {
        jobs::commits(&t)?;
    }
    if !paused(&t.state) && jobs::tidy_due(&t) {
        jobs::tidy(&t)?;
    }
    // layered orchestration: what the jobs staged, approved or not
    if !paused(&t.state) {
        t.review()?;
    }
    Ok(())
}

fn paused(state: &State) -> bool {
    state.get(PAUSE).and_then(|v| v.parse::<i64>().ok()).is_some_and(|until| until > crate::output::now())
}

// A deferred answer is not approval to modify a different note revision.
// An existing question with no stamp keeps its original applicability rules.
fn ask_applies(project: &Project, action: &Value) -> std::result::Result<(), String> {
    act::applicable(project, action)?;
    if let Some(expected) = action.get("_review_subject")
        && act::review_subject(project, action).as_ref() != Some(expected)
    {
        return Err("the reviewed subject changed".into());
    }
    Ok(())
}

/// A saved draft from the retired raw-conversation listener is history, not
/// an authorization to re-open its source or write it on a future run.
fn retired_job(job: &str) -> bool {
    matches!(job, "listen" | "context")
}

fn retired_ask(state: &State, id: i64) -> Option<String> {
    let fp = store::verdict_of_ask(state, id)?;
    store::verdict(state, &fp).filter(|v| retired_job(&v.job)).map(|_| fp)
}

/// The questions kept right: one whose action can no longer be done goes
/// (the step was closed meanwhile), one unanswered for `gate::ASK_DAYS`
/// is let go (decided again only on new evidence).
pub fn keep_asks(project: &Project, state: &State) {
    let now = crate::output::now();
    let old: Vec<i64> =
        store::asks_before(state, now - gate::ASK_DAYS * 86_400).into_iter().map(|(id, _)| id).collect();
    for a in store::open_asks(state) {
        let status = if retired_ask(state, a.id).is_some() || ask_applies(project, &a.action).is_err() {
            "moot"
        } else if old.contains(&a.id) {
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
    if settings.mode == Mode::Off || settings.projects_off.contains(&project.name) {
        return;
    }
    // at once, here: tests, and measuring dry mode (PARAGMA_TEND_INLINE)
    if settings.mode == Mode::Now || std::env::var_os("PARAGMA_TEND_INLINE").is_some() {
        let _ = tend(home, project);
        return;
    }
    let Ok(state) = State::open(project) else { return };
    start_detached(home, project, &state);
}

/// The caller has already checked mode, source permissions and inline
/// policy. A passive caller supplies its own short-wait state connection.
pub(crate) fn start_detached(home: &Home, project: &Project, state: &State) {
    if paused(state) {
        return;
    }
    let now = crate::output::now();
    let last = state.get("decide:started").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let waiting = store::count_waiting(state) > 0;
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
    let settings = Settings::load(home);
    if settings.mode == Mode::Off || settings.projects_off.contains(&project.name) {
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
    let now = crate::output::now();
    let mut out = Vec::new();
    // a question whose action was done meanwhile is not shown
    keep_asks(project, state);
    // what is wrong with the mode itself, on one line
    let mut wrong: Vec<String> = Vec::new();
    if let Some(t) = state.get("decide:trouble").filter(|t| !t.is_empty()) {
        wrong.push(t);
    }
    if let Some(v) = state.get(gate::TEST).filter(|v| v.starts_with("fail")) {
        wrong.push(format!(
            "it only asks for now: the model disagreed with the user's own answers too often in its weekly test ({})",
            v.trim_start_matches("fail").trim()
        ));
    }
    for (job, _) in settings::JOBS {
        if gate::fused(state, job) {
            let l = store::job_labels(state, job, now - 14 * 86_400);
            wrong.push(format!(
                "its {job} work only asks for now ({} of {} taken back in 14 days)",
                l.undone, l.applied
            ));
        }
    }
    for (_, action, _) in store::with_status(state, "interrupted", now - 7 * 86_400) {
        let a: Value = serde_json::from_str(&action).unwrap_or_default();
        wrong.push(format!("it was stopped while it {}: check that it is whole", act::describe(&a)));
    }
    if !wrong.is_empty() {
        out.push(format!("autonomous mode: {}", wrong.join("; ")));
    }
    out.extend(talk::flagged_rules(project, state).into_iter().take(2));
    let note = crate::note::Note::parse(
        &crate::project::files::read_text(&project.note_file(crate::project::plan::FILE)).unwrap_or_default(),
    );
    let steps = crate::project::plan::steps(&note);
    if settings.works(&project.name, "tidy", "writes")
        && let Some(next) = state.get("decide:next").filter(|n| !n.is_empty())
        && let Some(basis) = state.get("decide:next-basis").and_then(|s| serde_json::from_str::<Value>(&s).ok())
        && let Some(source) =
            jobs::advice_source(&note, &next, &basis, now, settings.works(&project.name, "code", "code"))
        && let Some(n) = steps.iter().position(|s| s.open() && s.text == next)
    {
        out.push(format!("Decision suggests step {}: {} [project.md#Steps; agent handoff {} in project.md#Handoffs]. The handoff names this work; confirm it still applies.", n + 1, crate::output::one_line(&next,100), source + 1));
    }
    // steps pg thinks may be done: said, never asked
    let mut maybe = gate::maybe_list(state);
    maybe.retain(|(s, at)| now - at < 14 * 86_400 && steps.iter().any(|x| x.open() && x.text == *s));
    let _ = state.set(gate::MAYBE, &serde_json::to_string(&maybe).unwrap_or_default());
    if !maybe.is_empty() {
        let numbers: Vec<usize> =
            maybe.iter().filter_map(|(s, _)| steps.iter().position(|x| x.text == *s).map(|i| i + 1)).collect();
        let shown: Vec<String> = numbers
            .iter()
            .take(4)
            .map(|n| format!("{n}. {}", crate::output::one_line(&steps[n - 1].text, 50)))
            .collect();
        let list: Vec<String> = numbers.iter().map(|n| n.to_string()).collect();
        out.push(format!(
            "pg thinks these steps may be done: {} (if so: pg steps --done {}; it ticks them off itself when the work says so)",
            shown.join("; "),
            list.join(",")
        ));
    }
    let asks = store::open_asks(state);
    let reviewing = store::count_staged(state);
    let waiting = store::count_waiting(state);
    if reviewing + waiting > 0 && !paused(state) && asks.len() < gate::ASKS {
        // Choices remain available by number in status, but ordinary
        // briefings don't interrupt a batch whose reviewer is still busy.
        out.push(format!("autonomy: {waiting} queued, {reviewing} awaiting review (pg setup --autonomy status)"));
    } else if !asks.is_empty() {
        let mut shown: Vec<String> = asks.iter().take(2).map(|a| format!("p{}. {}", a.id, a.text)).collect();
        if asks.len() > 2 {
            shown.push(format!("and {} more: pg setup --autonomy status lists them", asks.len() - 2));
        }
        out.push(format!(
            "pg is not sure and asks: answer it yourself when the work shows it, \
             the user only when it is their choice (pg write --answer p<n> \"yes|no: why\"):\n{}",
            shown.iter().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")
        ));
    }
    out.extend(jobs::skill_lines(state).into_iter().take(1));
    // a merge by an agent that lost something, said for a week
    if let Some(v) = state.get(upkeep::LOST).and_then(|v| serde_json::from_str::<Value>(&v).ok())
        && now - v["at"].as_i64().unwrap_or(0) < 7 * 86_400
        && let Some(text) = v["text"].as_str()
    {
        out.push(format!("upkeep: {text}"));
    }
    out.extend(weekly_line(state));
    let did = state
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM decide_ledger WHERE status='applied' AND by='model' AND at >= ?1",
            [now - 86_400],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or_default();
    if did > 0 {
        out.push(format!("pg did {did} thing(s) by itself in the last day (pg undo lists them, and takes any back)"));
    }
    out
}

/// The user's (or the agent's) answer to a question pg asked. `why`: the
/// reason given with it; only an answer with a reason teaches pg (an agent
/// saying yes to everything must not move its lines).
pub fn answer(home: &Home, project: &Project, id: i64, yes: bool, why: Option<&str>) -> Result<String> {
    let state = State::open(project)?;
    let _ = home;
    let Some(ask) = store::open_asks(&state).into_iter().find(|a| a.id == id) else {
        anyhow::bail!("no open question p{id} (the brief lists them)");
    };
    if let Some(fp) = retired_ask(&state, id) {
        store::close_ask(&state, id, "moot")?;
        store::mark_verdict(&state, &fp, "moot", None)?;
        return Ok(format!("ok p{id}: retired conversation proposal; save any chosen memory explicitly"));
    }
    let fp = store::verdict_of_ask(&state, id);
    let by = if why.is_some_and(|w| !w.trim().is_empty()) { "answer" } else { "answered" };
    let mark = |status: &str| {
        if let Some(fp) = &fp {
            let _ = store::mark_verdict(&state, fp, status, Some(by));
        }
    };
    // asked a while ago: the step may have been closed meanwhile
    if let Err(why) = ask_applies(project, &ask.action) {
        store::close_ask(&state, id, "moot")?;
        if let Some(fp) = &fp {
            let _ = store::mark_verdict(&state, fp, "moot", None);
        }
        return Ok(format!("ok p{id}: nothing left to do ({why})"));
    }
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
        store::answer(&state, id, false)?;
        mark("refused");
        logged("refused");
        return Ok(format!("ok p{id}: left as it is, and not asked again"));
    }
    // A failure before mutation leaves the question open. A known
    // partial mutation must not be blindly attempted a second time.
    let undo = match act::apply(project, &ask.action) {
        Err(e) if matches!(e.downcast_ref::<act::Recovery>(), Some(act::Recovery::Incomplete(_))) => {
            mark("interrupted");
            logged("interrupted");
            store::close_ask(&state, id, "interrupted")?;
            return Err(e);
        }
        result => result?,
    };
    store::answer(&state, id, true)?;
    mark("applied");
    logged("applied");
    let mut result = format!("ok p{id}: {}", act::describe(&ask.action));
    if let Some(recovery) = undo["recovery"].as_str() {
        result.push_str(&format!("; recovery: {}", crate::output::one_line(recovery, 300)));
    }
    Ok(result)
}

/// What an agent did by hand that pg had a verdict on (a step ticked or
/// opened again): a label, no one asked.
fn observe(state: &State, fp: &str, right: bool) {
    if let Some(v) = store::verdict(state, fp)
        && v.by == "model"
        && !matches!(v.status.as_str(), "applied" | "undone" | "applying" | "interrupted")
    {
        let _ = store::work_label(state, &v, right);
    }
}

/// The plan's steps as they were, against the plan now: a step an agent
/// ticked by hand labels pg's own verdict on ticking it (right); one an
/// agent opened again, or an open one taken out (it will not be done),
/// labels it wrong. Nothing when the mode never judged it.
pub fn observe_plan(project: &Project, before: &[crate::project::plan::Step]) {
    if Settings::load(&Home::locate()).mode == Mode::Off {
        return;
    }
    let Ok(state) = State::open(project) else { return };
    let note = crate::note::Note::parse(
        &crate::project::files::read_text(&project.note_file(crate::project::plan::FILE)).unwrap_or_default(),
    );
    for now in crate::project::plan::steps(&note) {
        let Some(was) = before.iter().find(|s| s.text == now.text) else { continue };
        let fp = act::fingerprint(&serde_json::json!({"op": "close_step", "text": now.text}));
        if now.dropped && !was.dropped {
            // an open step taken out will not be done: "it is done" was wrong
            if !was.done {
                observe(&state, &fp, false);
            }
        } else if was.done != now.done {
            observe(&state, &fp, now.done);
        }
    }
}

/// A decision an agent superseded by hand: pg's verdicts on replacing it
/// were right.
pub fn observe_superseded(project: &Project, old: &str) {
    let Ok(state) = State::open(project) else { return };
    if store::ensure(&state).is_err() {
        return;
    }
    let prefix = format!("retire|{old}|");
    let fps: Vec<String> = state
        .conn()
        .prepare("SELECT fp FROM decide_ledger WHERE substr(fp, 1, length(?1)) = ?1")
        .and_then(|mut st| st.query_map([&prefix], |r| r.get(0)).map(|r| r.flatten().collect()))
        .unwrap_or_default();
    for fp in fps {
        observe(&state, &fp, true);
    }
}

/// The size of what pg gives agents (a brief, an answer of pg find), kept
/// a day at a time: "sum count" under `decide:size:<what>:<day>`.
pub fn measure(state: &State, what: &str, tokens: u64) {
    let key = format!("decide:size:{what}:{}", crate::output::date(crate::output::now()));
    let (sum, n) = state
        .get(&key)
        .and_then(|v| {
            let mut p = v.split_whitespace();
            Some((p.next()?.parse::<u64>().ok()?, p.next()?.parse::<u64>().ok()?))
        })
        .unwrap_or((0, 0));
    let _ = state.set(&key, &format!("{} {}", sum + tokens, n + 1));
}

/// The average size of what pg gave agents over the 7 days ending `days_ago`
/// days ago, and how many times: (tokens, times).
pub fn measured(state: &State, what: &str, days_ago: i64) -> Option<(u64, u64)> {
    let now = crate::output::now();
    let (mut sum, mut n) = (0u64, 0u64);
    for d in days_ago..days_ago + 7 {
        if let Some(v) = state.get(&format!("decide:size:{what}:{}", crate::output::date(now - d * 86_400))) {
            let mut p = v.split_whitespace();
            sum += p.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
            n += p.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        }
    }
    (n > 0).then(|| (sum / n, n))
}

/// Why the autonomous mode did one of its actions (a `pg undo` entry): the
/// reason the gate put together, the reviewer's answer, the line.
pub fn why(state: &State, e: &crate::state::journal::Entry) -> Option<String> {
    let crate::state::journal::Did::Auto { what, detail, .. } = &e.did else { return None };
    if what != "model" {
        return None;
    }
    let u: Value = serde_json::from_str(detail).ok()?;
    let v = store::verdict(state, u["fp"].as_str()?)?;
    Some(reason_line(&v))
}

/// A verdict's reason for people: what the model said and why, the
/// reviewer's or the second check's answer when there was one.
pub fn reason_line(v: &store::Verdict) -> String {
    let mut s = v.reason.clone();
    if v.second >= 0.0 {
        s.push_str(&format!("; checked again: {:.2}", v.second));
    }
    if s.is_empty() { format!("the model was {:.2} sure", v.sure) } else { s }
}

/// Once a week, in the first brief after it: what the autonomous mode did
/// that week.
fn weekly_line(state: &State) -> Option<String> {
    let now = crate::output::now();
    let last = state.get("decide:weekly").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    if now - last < 7 * 86_400 {
        return None;
    }
    let _ = state.set("decide:weekly", &now.to_string());
    if last == 0 {
        return None; // the first week starts now
    }
    let acc = store::accuracy(state, now - 7 * 86_400);
    let (mut did, mut back, mut waiting, mut yes, mut no) = (0, 0, 0, 0, 0);
    for (_, a, u, w, y, n) in acc {
        did += a;
        back += u;
        waiting += w;
        yes += y;
        no += n;
    }
    if did + waiting + yes + no == 0 {
        return None;
    }
    Some(format!(
        "this week the autonomous mode did {did} thing(s) by itself ({back} taken back), {} of its questions were answered, {waiting} wait (pg setup --autonomy status)",
        yes + no
    ))
}

/// What pg asks about a conversation's own work, for that conversation's
/// hooks: each question once a day there, two at most.
#[cfg(test)] // v0.9 reference only; v1 hooks cannot display questions or mark them seen.
pub fn asks_for(project: &Project, state: &State, conversation: &str) -> Vec<String> {
    if conversation.is_empty() || Settings::load(&Home::locate()).mode == Mode::Off {
        return Vec::new();
    }
    keep_asks(project, state);
    let since = crate::output::now() - 86_400;
    let mut out = Vec::new();
    for a in store::open_asks(state).into_iter().filter(|a| a.conversation == conversation) {
        let key = format!("ask:p{}", a.id);
        if state.shown_to_me(&key, since).unwrap_or(false) {
            continue;
        }
        let _ = state.shown(std::slice::from_ref(&key));
        out.push(format!(
            "pg asks about this conversation's work: p{}. {} (answer when the work shows it: pg write --answer p{} \"yes|no: why\")",
            a.id, a.text, a.id
        ));
        if out.len() == 2 {
            break;
        }
    }
    out
}

/// A hook of an agent ran: when, which, how long (pg doctor and the status
/// say whether the hooks fire, and how slow the slowest was this week).
pub fn hook_seen(state: &State, agent: &str, event: &str, ms: u64) {
    let now = crate::output::now();
    let _ = state.set(&format!("hooks:{agent}"), &format!("{now} {ms} {event}"));
    let slow_key = format!("hooks:{agent}:slow");
    let slow = state.get(&slow_key).unwrap_or_default();
    let mut parts = slow.split_whitespace();
    let (old_ms, old_at) = (
        parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0),
        parts.next().and_then(|v| v.parse::<i64>().ok()).unwrap_or(0),
    );
    if ms > old_ms || now - old_at > 7 * 86_400 {
        let _ = state.set(&slow_key, &format!("{ms} {now} {event}"));
    }
}

/// The upkeep task for an agent at its `pg finish`, once.
pub fn upkeep_task(project: &Project, state: &State) -> Option<String> {
    let s = Settings::load(&Home::locate());
    if !s.works(&project.name, "upkeep", "writes") {
        return None;
    }
    upkeep::task_line(state)
}

/// How the hooks fare, a line for each agent (Claude Code, Codex).
pub fn hook_lines(state: &State) -> Vec<String> {
    let now = crate::output::now();
    let mut out = Vec::new();
    for (agent, name) in [("claude", "Claude Code"), ("codex", "Codex")] {
        let Some(last) = state.get(&format!("hooks:{agent}")) else { continue };
        let mut p = last.split_whitespace();
        let at = p.next().and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        let ms = p.next().unwrap_or("0");
        let event = p.next().unwrap_or("");
        let slow = state.get(&format!("hooks:{agent}:slow")).unwrap_or_default();
        let slow_ms = slow.split_whitespace().next().unwrap_or("0");
        out.push(format!(
            "hooks of {name}: last {} ({event}, {ms} ms); slowest this week {slow_ms} ms",
            crate::output::ago(at, now)
        ));
    }
    out
}

/// pg doctor's look at the autonomous mode, putting right what it can:
/// what it did that is no longer so (taken back by hand: counted as taken
/// back, which it learns from), actions stopped halfway, questions with
/// nothing left to do, jobs waiting for days. What it found, a line each.
pub fn repair(project: &Project, state: &State) -> Vec<String> {
    let mut out = Vec::new();
    let now = crate::output::now();
    keep_asks(project, state);
    interrupted(state);
    let note = crate::note::Note::parse(
        &crate::project::files::read_text(&project.note_file(crate::project::plan::FILE)).unwrap_or_default(),
    );
    let steps = crate::project::plan::steps(&note);
    let index = crate::index::Index::open(project).ok();
    let mut undone = Vec::new();
    for (fp, action, _) in store::with_status(state, "applied", now - 90 * 86_400) {
        let a: Value = serde_json::from_str(&action).unwrap_or_default();
        let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
        let gone = match s("op").as_str() {
            "close_step" => steps.iter().any(|st| st.text == s("text") && !st.done && !st.dropped),
            "archive" => project.dir.join(s("rel")).is_file(),
            "retire" => index
                .as_ref()
                .and_then(|i| i.note_by_ref(&s("old")).ok().flatten().map(|r| i.props_at(&r.path)))
                .is_some_and(|p| p["status"].as_str() == Some("active")),
            _ => false,
        };
        if gone {
            let _ = store::mark_verdict(state, &fp, "undone", None);
            undone.push(act::describe(&a));
        }
    }
    if !undone.is_empty() {
        out.push(format!(
            "{} taken back by hand since (counted as taken back, it learns from them): {}",
            undone.len(),
            undone.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
        ));
    }
    let stopped = store::with_status(state, "interrupted", now - 30 * 86_400).len();
    if stopped > 0 {
        out.push(format!(
            "{stopped} action(s) stopped halfway in the last 30 days: the brief names them; check they are whole"
        ));
    }
    let old_jobs = store::waiting(state).unwrap_or_default().iter().filter(|j| j.tries > 0).count();
    if old_jobs > 0 {
        out.push(format!("{old_jobs} job(s) tried and waiting: {}", state.get("decide:trouble").unwrap_or_default()));
    }
    out
}

/// The newest pg on npm, looked up at most once a day in the background
/// (`pg tend --latest`), kept in `<home>/latest`: "0.7.3 <when looked>".
const LATEST: &str = "latest";

/// A line for the brief when npm has a newer pg than this one.
pub fn newer_line(home: &Home) -> Option<String> {
    if let Some(line) = crate::sync::format::newer_line(&crate::sync::Status::load(home)) {
        return Some(line);
    }
    let text = std::fs::read_to_string(home.root.join(LATEST)).ok()?;
    let latest = text.split_whitespace().next()?;
    let num = crate::sync::format::numbers;
    (num(latest) > num(env!("CARGO_PKG_VERSION"))).then(|| {
        format!(
            "pg {latest} is out (this is {}): npm install -g paragma@latest (what changed: github.com/Utku4836/Paragma/releases)",
            env!("CARGO_PKG_VERSION")
        )
    })
}

/// Once a day, in the background: npm's newest pg looked up. Not with a
/// memory kept offline (PARAGMA_NO_SYNC) or somewhere else (tests).
pub fn check_latest_later(home: &Home) {
    if std::env::var_os("PARAGMA_NO_SYNC").is_some() || std::env::var_os("PARAGMA_HOME").is_some_and(|h| !h.is_empty())
    {
        return;
    }
    let path = home.root.join(LATEST);
    let looked = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.split_whitespace().nth(1).and_then(|w| w.parse::<i64>().ok()))
        .unwrap_or(0);
    if crate::output::now() - looked < 86_400 {
        return;
    }
    // looked now, so a second command does not start a second look
    let old = std::fs::read_to_string(&path).ok().and_then(|t| t.split_whitespace().next().map(str::to_string));
    let _ = std::fs::write(
        &path,
        format!(
            "{} {}
",
            old.as_deref().unwrap_or("0"),
            crate::output::now()
        ),
    );
    let Ok(exe) = std::env::current_exe() else { return };
    let mut c = std::process::Command::new(exe);
    c.args(["tend", "--latest"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _ = crate::sync::detach(&mut c);
}

/// npm's newest pg, written to `<home>/latest`.
pub fn look_up_latest(home: &Home) {
    let Ok(o) = std::process::Command::new("curl")
        .args(["-s", "--max-time", "10", "https://registry.npmjs.org/paragma/latest"])
        .output()
    else {
        return;
    };
    let v: Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
    if let Some(version) = v["version"].as_str() {
        let _ = std::fs::write(
            home.root.join(LATEST),
            format!(
                "{version} {}
",
                crate::output::now()
            ),
        );
    }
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

#[cfg(test)]
mod calibration_tests {
    use super::*;

    #[test]
    fn migrated_votes_only_lower_the_line_for_the_resolved_model_and_discipline() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = Home { root: tmp.path().to_path_buf() };
        let project = home.create_project("decision-fixture")?;
        let state = State::open(&project)?;
        store::ensure(&state)?;
        // Simulate a DB whose previous executable wrote votes without any
        // model provenance, including manually observed work labels.
        state.conn().execute_batch(
            "ALTER TABLE decide_ledger DROP COLUMN worker_model;
             ALTER TABLE decide_ledger DROP COLUMN calibration;
             ALTER TABLE decide_work DROP COLUMN calibration;",
        )?;
        for i in 0..12 {
            let fp = format!("legacy-{i}");
            state.conn().execute(
                "INSERT INTO decide_ledger(fp,at,job,question,status,by,sure) VALUES(?1,?2,'tidy','pair','applied','answer',0.9)",
                rusqlite::params![fp, crate::output::now()],
            )?;
            state.conn().execute(
                "INSERT INTO decide_work(fp,at,question,sure,right) VALUES(?1,?2,'pair',0.9,1)",
                rusqlite::params![fp, crate::output::now()],
            )?;
        }
        drop(state);
        let state = State::open(&project)?;
        store::ensure(&state)?;
        let t = Tend {
            home: &home,
            project: &project,
            settings: Settings::load(&home),
            key: "synthetic-fixture-key".into(),
            state,
            worker: Default::default(),
            secrets: Vec::new(),
            touched: Default::default(),
            trouble: Default::default(),
            staged: Default::default(),
            bursts: Default::default(),
            taken: Default::default(),
        };
        let base = t.settings.base_line("close_step");
        let line = |job, op, q| t.act_for(q, op, &t.calibration(job, op));
        assert!(t.calibration("tidy", "close_step").is_empty());
        assert_eq!(line("tidy", "close_step", "pair"), base);
        assert_eq!(store::verdict(&t.state, "legacy-0").unwrap().calibration, "");

        // Synthetic replies, no endpoint or live credentials needed.
        t.worker.set("gemini-decision-1".into()).unwrap();
        let scope = t.calibration("tidy", "close_step");
        assert_eq!(line("tidy", "close_step", "pair"), base);
        for i in 0..12 {
            let v = store::Verdict {
                fp: format!("resolved-{i}"),
                job: "tidy".into(),
                question: "pair".into(),
                status: "applied".into(),
                by: "answer".into(),
                sure: 0.9,
                worker_model: t.worker_model().into(),
                calibration: scope.clone(),
                ..Default::default()
            };
            if i < 6 {
                store::set_verdict(&t.state, &v)?;
            } else {
                store::work_label(&t.state, &v, true)?;
            }
        }
        assert!(line("tidy", "close_step", "pair") < base);
        assert_eq!(line("sort", "close_step", "pair"), base);
        assert_eq!(line("tidy", "archive", "pair"), t.settings.base_line("archive"));
        assert_eq!(line("tidy", "close_step", "different"), base);
        for i in 0..4 {
            store::set_verdict(
                &t.state,
                &store::Verdict {
                    fp: format!("fuse-{i}"),
                    job: "tidy".into(),
                    status: "undone".into(),
                    worker_model: t.worker_model().into(),
                    calibration: scope.clone(),
                    ..Default::default()
                },
            )?;
        }
        t.state.set(gate::TEST, "fail fixture")?;

        let t = Tend { worker: std::cell::OnceCell::from("gemini-decision-2".to_owned()), ..t };
        let new_scope = t.calibration("tidy", "close_step");
        assert_ne!(new_scope, scope);
        assert_eq!(t.act_for("pair", "close_step", &new_scope), base);
        assert!(t.fused("tidy") && t.failed_test());

        let t = Tend { worker: std::cell::OnceCell::from("auto".to_owned()), ..t };
        assert!(t.calibration("tidy", "close_step").is_empty());
        Ok(())
    }
}
