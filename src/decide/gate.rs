//! The one gate every action of the autonomous mode goes through. The jobs
//! (talk.rs, jobs.rs) only propose; the gate, in code, decides what
//! happens, in this order:
//!
//! 1. the ledger: an action with a verdict (done, asked, refused, taken
//!    back) is not decided again; one left aside is decided again only when
//!    what it was judged on changed. The model's noise cannot add up;
//! 2. still to be done (the step still open, the note still there), one
//!    thing at a time (nothing else in this run, nor a question waiting, is
//!    about the same thing), and a step another conversation took is left
//!    to it;
//! 3. as sure as the model is, against the line for that kind of question:
//!    from what it costs when wrong (`Settings::base_line`), then from the
//!    labels (calibrated: how often it was right when it said that much);
//! 4. the second check (layered orchestration off): the same question the
//!    other way round, for what is hard to see once done;
//! 5. the evidence (code must find what backs the action), the fuse (a kind
//!    of work taken back too often, or a model that failed its weekly
//!    test, only asks);
//! 6. time: what can wait a day (a step ticked by the day's tidying, a note
//!    archived, a decision marked replaced) must pass on two different
//!    days, two answers apart;
//! 7. the day's limit, the room for questions, and the burst guard (many
//!    actions of one kind in one run is suspect: past `BURST` they wait);
//! 8. layered orchestration on: the action is staged with its reason, and
//!    the action reviewer (`review`, the other model when there are two)
//!    approves it at the end of the run; off: it is done now. Either way
//!    the intent is written first: a pg stopped halfway is said in the
//!    brief.

use super::provider::Question;
use super::settings::{Mode, Settings};
use super::store::{self, Verdict};
use super::{Outcome, Tend, act};
use crate::output::now;
use serde_json::Value;

/// Most actions the model takes by itself in a day, in a project.
pub const DAY: i64 = 30;
/// Most questions waiting at once; past it, what can wait waits.
pub const ASKS: usize = 12;
/// A question not answered in this many days is let go.
pub const ASK_DAYS: i64 = 14;
/// Most actions of one kind in one run; the rest wait.
pub const BURST: usize = 5;
/// The action reviewer's own lines: it is a judge of right and wrong, not
/// sure of itself like the worker (measured on the real model, 2026-12-04:
/// right actions 0.77-0.93, wrong ones 0.08-0.14). Its score is the lower
/// of "is it right?" and "is it not a mistake?" (the same asked the other
/// way round). At or above `REVIEW`: approved; above `REVIEW_ASK`: asked;
/// below: stopped.
pub const REVIEW: f64 = 0.6;
pub const REVIEW_ASK: f64 = 0.35;

/// Two looks of a patient action at least this far apart (seconds).
pub const AGAIN: i64 = 20 * 3600;

/// `AGAIN`, or `PARAGMA_AGAIN_SECS` (tests: two looks within one run).
pub fn again_after() -> i64 {
    std::env::var("PARAGMA_AGAIN_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(AGAIN)
}

/// What backs an action, found by code.
#[derive(Clone, Debug, PartialEq)]
pub enum Evidence {
    /// Not needed: the user's own words, a text written to be sorted.
    None,
    Found,
    Missing,
}

/// The same question in other words. `inverse`: a yes means no (a "still
/// work left?" against "finished?"), so a model that says yes to anything
/// cannot pass both.
pub struct Check {
    pub input: String,
    pub question: Question,
    pub inverse: bool,
}

/// What a job proposes.
pub struct Proposal {
    pub job: &'static str,
    /// The kind of question (step_done, pair, ...): what is learnt is per kind.
    pub question: &'static str,
    pub sure: f64,
    pub answer: String,
    pub action: Value,
    pub conversation: String,
    /// What the answer was given on, and the question as sent: kept for
    /// the labels, and its hash says when it changed.
    pub input: String,
    pub instructions: String,
    pub evidence: Evidence,
    /// What the evidence is, for the reason ("named in a handoff").
    pub because: String,
    pub check: Option<Check>,
    /// The job proposes it again later (the day's tidying): when the day's
    /// limit or the questions' room is full, it waits instead.
    pub again: bool,
    /// Not worth a question (which folder a note goes in): not sure enough
    /// to act, it is left, and decided again on new input.
    pub quiet: bool,
    /// It can wait a day: done only when two looks on different days agree.
    pub patient: bool,
    /// Said to the conversation once it is done.
    pub say: Option<String>,
    /// Independent witnesses of it (a handoff, a commit, the agent's words):
    /// two or more agreeing, it acts a little under the line.
    pub sources: usize,
}

impl Proposal {
    pub fn new(job: &'static str, question: &'static str, sure: f64, answer: &str, action: Value) -> Proposal {
        Proposal {
            job,
            question,
            sure,
            answer: answer.to_string(),
            action,
            conversation: String::new(),
            input: String::new(),
            instructions: String::new(),
            evidence: Evidence::None,
            because: String::new(),
            check: None,
            again: false,
            quiet: false,
            patient: false,
            say: None,
            sources: 1,
        }
    }

    pub fn sources(mut self, n: usize) -> Proposal {
        self.sources = n;
        self
    }

    pub fn conversation(mut self, c: &str) -> Proposal {
        self.conversation = c.to_string();
        self
    }

    pub fn on(mut self, input: &str, q: &Question) -> Proposal {
        self.input = input.to_string();
        self.instructions = super::provider::question_json(q).to_string();
        self
    }

    pub fn evidence(mut self, found: bool) -> Proposal {
        self.evidence = if found { Evidence::Found } else { Evidence::Missing };
        self
    }

    pub fn because(mut self, why: &str) -> Proposal {
        self.because = why.to_string();
        self
    }

    pub fn check(mut self, input: &str, question: Question, inverse: bool) -> Proposal {
        self.check = Some(Check { input: input.to_string(), question, inverse });
        self
    }

    pub fn again(mut self) -> Proposal {
        self.again = true;
        self
    }

    pub fn quiet(mut self) -> Proposal {
        self.quiet = true;
        self
    }

    pub fn patient(mut self) -> Proposal {
        self.patient = true;
        self
    }

    pub fn say(mut self, line: &str) -> Proposal {
        self.say = Some(line.to_string());
        self
    }
}

/// An action waiting for the reviewer.
pub struct Staged {
    verdict: Verdict,
    action: Value,
    conversation: String,
    say: Option<String>,
    input: String,
}

/// Questions about facts of the work (was it done, is it over): never asked
/// of anyone; not sure, pg waits for evidence and looks again when the work
/// says more. Only what is the user's choice is asked.
pub const FACTS: &[&str] = &["step_done", "pair", "still_of_use", "still_holds"];

/// Steps pg thinks may be done but is not sure of: (step, since when).
pub const MAYBE: &str = "decide:maybe";

pub fn maybe_list(state: &crate::state::State) -> Vec<(String, i64)> {
    state.get(MAYBE).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// A short hash of a text (what an answer was given on).
pub fn hash(s: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    format!("{:016x}", h.finish())
}

#[derive(PartialEq)]
enum Level {
    Act,
    Ask,
    Leave,
}

impl Tend<'_> {
    pub fn propose(&self, p: Proposal) -> Outcome {
        let fp = act::fingerprint(&p.action);
        let seen = hash(&p.input);
        let prior = store::verdict(&self.state, &fp);
        // 1. decided before
        if let Some(v) = &prior {
            let settled = match v.status.as_str() {
                "left" | "expired" | "failed" | "moot" | "maybe" => v.seen == seen,
                // what dry mode decided holds only while it is dry
                "dry" => self.settings.mode == Mode::Dry,
                // waiting for a second look on another day
                "pending" => now() - v.at < again_after(),
                // staged by a run that did not finish: decided again
                "staged" => false,
                _ => true,
            };
            if settled {
                return Outcome::Known(v.status.clone());
            }
        }
        // 2. still to be done, one thing at a time, a step taken by another
        if act::applicable(self.project, &p.action).is_err() {
            return Outcome::Moot;
        }
        let target = act::target(&p.action);
        if self.touched.borrow().contains(&target) || self.waiting_targets().contains(&target) {
            return Outcome::Moot;
        }
        if p.action["op"] == "close_step"
            && let Some(by) = self.taken_by(p.action["text"].as_str().unwrap_or(""))
            && by != p.conversation
        {
            return Outcome::Moot;
        }
        self.touched.borrow_mut().insert(target.clone());
        let mut action = p.action.clone();
        action["question"] = Value::String(p.question.to_string());
        action["fp"] = Value::String(fp.clone());
        action["answer"] = Value::String(p.answer.clone());
        let op = action["op"].as_str().unwrap_or("").to_string();
        // 3. as sure as the model is
        let mut line = self.act_for(p.question, &op);
        // two independent witnesses agreeing: a little under the line
        if p.sources >= 2 {
            line = (((line - 0.05) * 100.0).round() / 100.0).max(0.85);
        }
        let ask = self.settings.ask;
        let level_of = |s: f64| {
            if s >= line {
                Level::Act
            } else if s >= ask {
                Level::Ask
            } else {
                Level::Leave
            }
        };
        let mut sure = p.sure;
        let mut level = level_of(sure);
        let mut second = -1.0;
        // 4. the second check, when no reviewer will look
        if level == Level::Act
            && !self.settings.layered
            && let Some(c) = &p.check
        {
            let Ok(a) = self.ask(&c.input, std::slice::from_ref(&c.question)) else {
                self.touched.borrow_mut().remove(&target);
                return Outcome::Later;
            };
            let y = a.get(&c.question.key).map_or(0.5, |x| x.yes());
            second = if c.inverse { 1.0 - y } else { y };
            sure = sure.min(second);
            level = level_of(sure);
        }
        // 5. the evidence, the fuses
        if level == Level::Act && (p.evidence == Evidence::Missing || self.fused(p.job) || self.failed_test()) {
            level = Level::Ask;
        }
        let reason = format!(
            "{}asked '{}', the model said {} at {:.2}; acting from {:.2}",
            if p.because.is_empty() { String::new() } else { format!("{}; ", p.because) },
            p.question,
            p.answer,
            p.sure,
            line
        );
        let mut v = Verdict {
            fp: fp.clone(),
            job: p.job.to_string(),
            question: p.question.to_string(),
            by: "model".into(),
            sure,
            seen: seen.clone(),
            target: act::describe(&action),
            action: action.to_string(),
            input: self.clean(&p.input),
            instructions: p.instructions.clone(),
            reason,
            second,
            ..Default::default()
        };
        // 6. time: a second look on another day
        if level == Level::Act && p.patient && self.settings.mode != Mode::Dry {
            let second_day = prior.as_ref().is_some_and(|v| v.status == "pending" && now() - v.at >= again_after());
            if !second_day {
                v.status = "pending".into();
                let _ = store::set_verdict(&self.state, &v);
                self.logged(&p, &v, "pending");
                return Outcome::Pending;
            }
        }
        if level == Level::Ask && p.quiet {
            level = Level::Leave;
        }
        // a fact of the work: waited for, never asked
        if level == Level::Ask && FACTS.contains(&p.question) && self.settings.mode != Mode::Dry {
            return self.wait_for_evidence(v, &action, p.job);
        }
        // 7. the day's limit, the room for questions
        if level == Level::Act && p.again && store::applied_since(&self.state, now() - 86_400) >= DAY {
            self.touched.borrow_mut().remove(&target);
            return Outcome::Later;
        }
        if level == Level::Ask && p.again && store::open_asks(&self.state).len() >= ASKS {
            self.touched.borrow_mut().remove(&target);
            return Outcome::Later;
        }
        if self.settings.mode == Mode::Dry && level != Level::Leave {
            v.status = "dry".into();
            let _ = store::set_verdict(&self.state, &v);
            self.logged(&p, &v, if level == Level::Act { "dry" } else { "dry, would ask" });
            return Outcome::Dry;
        }
        match level {
            Level::Act if self.settings.layered => {
                // 8. staged: the reviewer decides at the end of the run
                let Some(subject) = act::review_subject(self.project, &action) else {
                    return Outcome::Moot;
                };
                action["_review_subject"] = subject;
                v.action = action.to_string();
                v.status = "staged".into();
                let _ = store::set_verdict(&self.state, &v);
                self.logged(&p, &v, "staged");
                self.staged.borrow_mut().push(Staged {
                    verdict: v,
                    action,
                    conversation: p.conversation.clone(),
                    say: p.say.clone(),
                    input: p.input.clone(),
                });
                Outcome::Staged
            }
            Level::Act if self.burst(p.job, p.question) => {
                if p.again {
                    self.touched.borrow_mut().remove(&target);
                    return Outcome::Later;
                }
                if FACTS.contains(&p.question) {
                    return self.wait_for_evidence(v, &action, p.job);
                }
                self.ask_now(v, &action, &p.conversation, &p)
            }
            Level::Act => self.apply_now(v, &action, &p.conversation, p.say.as_deref(), Some(&p)),
            Level::Ask => self.ask_now(v, &action, &p.conversation, &p),
            Level::Leave => {
                v.status = "left".into();
                let _ = store::set_verdict(&self.state, &v);
                self.logged(&p, &v, "left");
                Outcome::Left
            }
        }
    }

    /// Done now, the intent written first.
    fn apply_now(
        &self,
        mut v: Verdict,
        action: &Value,
        conversation: &str,
        say: Option<&str>,
        p: Option<&Proposal>,
    ) -> Outcome {
        if act::applicable(self.project, action).is_err() {
            v.status = "moot".into();
            let _ = store::set_verdict(&self.state, &v);
            return Outcome::Moot;
        }
        v.status = "applying".into();
        if let Err(e) = store::set_verdict(&self.state, &v) {
            return Outcome::Failed(format!("could not save action intent: {e}"));
        }
        let outcome = match act::apply(self.project, action) {
            Ok(undo) => {
                v.status = "applied".into();
                if let Some(recovery) = undo["recovery"].as_str() {
                    // The motion is committed and its undo was recorded.
                    // Keep normal accounting, but surface any failed follow-up.
                    let warning = self.clean(&crate::output::one_line(recovery, 300));
                    v.reason.push_str(&format!("; recovery: {warning}"));
                    v.target.push_str(&format!("; recovery: {warning}"));
                    let _ = crate::cli::look::say_later(&self.state, conversation, &format!("pg: {warning}"));
                }
                if let Some(line) = say {
                    let _ = crate::cli::look::say_later(&self.state, conversation, line);
                }
                Outcome::Done
            }
            Err(e) => {
                v.status = match e.downcast_ref::<act::Recovery>() {
                    Some(act::Recovery::RolledBack) => "rolled_back",
                    Some(act::Recovery::Incomplete(_)) => "interrupted",
                    None => "failed",
                }
                .into();
                let detail = self.clean(&crate::output::one_line(&format!("{e:#}"), 300));
                v.reason.push_str(&format!("; {detail}"));
                Outcome::Failed(detail)
            }
        };
        let _ = store::set_verdict(&self.state, &v);
        self.log_verdict(p.map_or(v.job.as_str(), |p| p.job), &v, action, &v.status.clone());
        outcome
    }

    /// Not sure of a fact: nothing asked. A step becomes "may be done" (the
    /// brief says it, it is not offered as next, evidence closes it); the
    /// rest is left, and looked at again when what it is judged on changes.
    fn wait_for_evidence(&self, mut v: Verdict, action: &Value, job: &str) -> Outcome {
        let step = (action["op"] == "close_step").then(|| action["text"].as_str().unwrap_or("").to_string());
        v.status = if step.is_some() { "maybe" } else { "left" }.into();
        let _ = store::set_verdict(&self.state, &v);
        self.log_verdict(job, &v, action, "waits for evidence");
        if let Some(s) = step {
            let mut list = maybe_list(&self.state);
            if !list.iter().any(|(x, _)| *x == s) {
                list.push((s, now()));
                let _ = self.state.set(MAYBE, &serde_json::to_string(&list).unwrap_or_default());
            }
            return Outcome::Maybe;
        }
        Outcome::Left
    }

    fn ask_now(&self, mut v: Verdict, action: &Value, conversation: &str, p: &Proposal) -> Outcome {
        let text = format!("{}?", super::ask_text(action));
        let Some(subject) = act::review_subject(self.project, action) else { return Outcome::Moot };
        let mut guarded = action.clone();
        guarded["_review_subject"] = subject;
        v.action = guarded.to_string();
        let outcome = match store::ask(&self.state, conversation, &text, &guarded) {
            Ok(id) => {
                v.status = "asked".into();
                v.ask = Some(id);
                Outcome::Asked
            }
            Err(e) => {
                v.status = match e.downcast_ref::<act::Recovery>() {
                    Some(act::Recovery::RolledBack) => "rolled_back",
                    Some(act::Recovery::Incomplete(_)) => "interrupted",
                    None => "failed",
                }
                .into();
                let detail = self.clean(&crate::output::one_line(&format!("{e:#}"), 300));
                v.reason.push_str(&format!("; {detail}"));
                Outcome::Failed(detail)
            }
        };
        let _ = store::set_verdict(&self.state, &v);
        self.logged(p, &v, &v.status.clone());
        outcome
    }

    fn logged(&self, p: &Proposal, v: &Verdict, status: &str) {
        let action: Value = serde_json::from_str(&v.action).unwrap_or_default();
        self.log_verdict(p.job, v, &action, status);
    }

    fn log_verdict(&self, job: &str, v: &Verdict, action: &Value, status: &str) {
        let _ = store::log(
            &self.state,
            &store::Logged {
                job,
                question: &v.question,
                model: &self.settings.model,
                sure: v.sure,
                answer: action["answer"].as_str().unwrap_or(""),
                action: action["op"].as_str().unwrap_or(""),
                target: &v.target,
                status,
            },
        );
    }

    /// One more action of this kind in this run: too many is suspect.
    fn burst(&self, job: &str, question: &str) -> bool {
        let mut b = self.bursts.borrow_mut();
        let n = b.entry(format!("{job}/{question}")).or_insert(0);
        *n += 1;
        // a folder split moves its notes together: that many is meant
        *n > if question == "split_folder" { 40 } else { BURST }
    }

    /// What the questions still waiting are about.
    fn waiting_targets(&self) -> Vec<String> {
        store::open_asks(&self.state).iter().map(|a| act::target(&a.action)).collect()
    }

    /// The conversation that took a step (pg steps --take) and works on it.
    fn taken_by(&self, step: &str) -> Option<String> {
        let mut cache = self.taken.borrow_mut();
        if cache.is_none() {
            let mut out = Vec::new();
            if let Ok(facts) = crate::cli::perceive::facts(self.project, &self.state, false) {
                let note = crate::note::Note::parse(
                    &crate::project::files::read_text(&self.project.note_file(crate::project::plan::FILE))
                        .unwrap_or_default(),
                );
                let steps = crate::project::plan::steps(&note);
                for (n, claim) in crate::kernel::conversations::claims(&facts) {
                    if let Some(s) = n.checked_sub(1).and_then(|i| steps.get(i)) {
                        out.push((s.text.clone(), claim.conversation));
                    }
                }
            }
            *cache = Some(out);
        }
        cache.as_ref()?.iter().find(|(s, _)| s == step).map(|(_, c)| c.clone())
    }

    /// The fuse: in the last 14 days the user took back a third or more of
    /// what this kind of work did by itself (4 at least): it only asks.
    pub fn fused(&self, job: &str) -> bool {
        fused(&self.state, job)
    }

    /// The model failed its weekly test against the user's own answers.
    pub fn failed_test(&self) -> bool {
        failed_test(&self.state)
    }

    /// The action reviewer (layered orchestration): every action staged in
    /// this run, each with its reason and what it was judged on, asked in
    /// one request ("is it right to do this?"), of the other model when
    /// there are two. Approved: done; not sure: asked; else left.
    pub fn review(&self) -> anyhow::Result<()> {
        let staged: Vec<Staged> = std::mem::take(&mut *self.staged.borrow_mut());
        if staged.is_empty() {
            return Ok(());
        }
        let other = self.settings.second(self.home);
        let (settings, key): (&Settings, String) = match &other {
            Some(s) => (s, super::settings::key(self.home, s.key_var()).unwrap_or_default()),
            None => (&self.settings, self.key.clone()),
        };
        for chunk in staged.chunks(12) {
            let mut input = String::from(
                "Actions a memory tool means to take on a software project's memory, each with why and what it was judged on.\n\n",
            );
            for (i, s) in chunk.iter().enumerate() {
                input.push_str(&format!(
                    "Action {}: {}.\nWhy: {}\nJudged on:\n{}\n\n",
                    i + 1,
                    super::ask_text(&s.action).trim_end_matches('?'),
                    s.verdict.reason,
                    crate::output::clip(&s.input, 1500)
                ));
            }
            let mut qs: Vec<Question> =
                (1..=chunk.len()).map(|i| super::questions::action_right(&format!("a{i}"), i)).collect();
            qs.extend((1..=chunk.len()).map(|i| super::questions::action_mistake(&format!("m{i}"), i)));
            let input = self.clean(&input);
            let answers = match super::provider::ask(settings, &key, &input, &qs) {
                Ok(r) => r.answers,
                // no answer: they stay staged, and are proposed again next time
                Err(_) => return Ok(()),
            };
            for (i, s) in chunk.iter().enumerate() {
                let right = answers.get(&format!("a{}", i + 1)).map_or(0.0, |a| a.yes());
                let mistake = answers.get(&format!("m{}", i + 1)).map_or(1.0, |a| a.yes());
                let y = right.min(1.0 - mistake);
                let mut v = Verdict { second: y, ..s.verdict.clone() };
                if y >= REVIEW && !self.burst(&v.job, &v.question) {
                    self.apply_now(v, &s.action, &s.conversation, s.say.as_deref(), None);
                } else if y >= REVIEW_ASK && FACTS.contains(&v.question.as_str()) {
                    self.wait_for_evidence(v, &s.action, &s.verdict.job.clone());
                } else if y >= REVIEW_ASK {
                    let text = format!("{}?", super::ask_text(&s.action));
                    if let Ok(id) = store::ask(&self.state, &s.conversation, &text, &s.action) {
                        v.status = "asked".into();
                        v.ask = Some(id);
                    }
                    let _ = store::set_verdict(&self.state, &v);
                    self.log_verdict(&v.job.clone(), &v, &s.action, "asked by the reviewer");
                } else {
                    v.status = "left".into();
                    let _ = store::set_verdict(&self.state, &v);
                    self.log_verdict(&v.job.clone(), &v, &s.action, "stopped by the reviewer");
                }
            }
        }
        Ok(())
    }
}

pub fn fused(state: &crate::state::State, job: &str) -> bool {
    let l = store::job_labels(state, job, now() - 14 * 86_400);
    l.applied >= 4 && l.undone * 3 >= l.applied
}

/// The key of the weekly test's result: "fail <rate>" while it fails.
pub const TEST: &str = "decide:selftest";

pub fn failed_test(state: &crate::state::State) -> bool {
    state.get(TEST).is_some_and(|v| v.starts_with("fail"))
}

/// The line to act at for a kind of question, from what was learnt:
/// taken back one in five of 5 or more: 0.97; of the questions asked at
/// 0.8 or more and answered with a reason (8 or more), nine in ten yes:
/// 0.05 lower (not under 0.85); half or more no: 0.95.
pub fn learnt(act: f64, l: &store::Labels) -> f64 {
    if l.applied >= 5 && l.undone * 5 >= l.applied {
        return act.max(0.97);
    }
    let answered = l.yes + l.no;
    if answered >= 8 {
        if l.yes * 10 >= answered * 9 {
            return (((act - 0.05) * 100.0).round() / 100.0).max(0.85);
        }
        if l.no * 2 >= answered {
            return act.max(0.95);
        }
    }
    act
}

/// The line from the labels themselves: the lowest one where, of 10 or
/// more labels the model was at least that sure of, nine in ten were
/// right. None when there are not enough labels yet. It may go down to 0.7:
/// the model's right answers often sit there (steps done: 0.64-0.89 in a
/// week of real use), and the labels must prove it first.
pub fn calibrated(samples: &[(f64, bool)]) -> Option<f64> {
    for x in [0.7, 0.75, 0.8, 0.85, 0.9, 0.93, 0.95, 0.97] {
        let above: Vec<&(f64, bool)> = samples.iter().filter(|(s, _)| *s >= x).collect();
        if above.len() < 10 {
            return None;
        }
        let right = above.iter().filter(|(_, r)| *r).count();
        if right * 10 >= above.len() * 9 {
            return Some(x);
        }
    }
    // wrong too often even when nearly certain
    Some(0.99)
}

/// Whether a text names a step: most of its own words are in it (words of
/// four letters or more; at least one, at most three needed).
pub fn names(step: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    let words: Vec<String> = step
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
        .map(str::to_lowercase)
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if words.is_empty() {
        return false;
    }
    let needed = words.len().div_ceil(2).clamp(1, 3);
    words.iter().filter(|w| text.contains(w.as_str())).count() >= needed
}

/// Words too common to name anything.
const STOP: &[&str] = &[
    "with", "from", "that", "this", "then", "than", "when", "what", "where", "which", "into", "only", "also", "more",
    "make", "made", "done", "work", "step", "steps", "after", "before", "first", "next", "later", "each", "every",
    "they", "them", "their", "there", "here", "have", "will", "would", "should", "could", "about", "over", "under",
    "pg's", "ile", "için", "gibi", "daha", "sonra", "önce", "olarak",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learnt_lines() {
        let l = |applied, undone, yes, no| store::Labels { applied, undone, yes, no };
        assert_eq!(learnt(0.9, &l(0, 0, 0, 0)), 0.9);
        assert_eq!(learnt(0.9, &l(5, 1, 0, 0)), 0.97);
        assert_eq!(learnt(0.9, &l(10, 1, 0, 0)), 0.9);
        assert!((learnt(0.9, &l(0, 0, 9, 1)) - 0.85).abs() < 1e-9);
        assert_eq!(learnt(0.9, &l(0, 0, 4, 4)), 0.95);
        assert_eq!(learnt(0.9, &l(0, 0, 7, 3)), 0.9);
    }

    #[test]
    fn calibrated_lines() {
        assert_eq!(calibrated(&[(0.95, true); 5]), None);
        assert_eq!(calibrated(&[(0.82, true); 12]), Some(0.7));
        assert_eq!(calibrated(&[(0.72, true); 12]), Some(0.7));
        // right at 0.72 but wrong at 0.7: the line stays above the wrong ones
        let mut low = vec![(0.7, false); 4];
        low.extend(vec![(0.78, true); 12]);
        assert_eq!(calibrated(&low), Some(0.75));
        let mut mixed = vec![(0.82, false); 6];
        mixed.extend(vec![(0.92, true); 12]);
        assert_eq!(calibrated(&mixed), Some(0.85));
        assert_eq!(calibrated(&[(0.98, false); 12]), Some(0.99));
    }

    #[test]
    fn a_step_named() {
        assert!(names("Fast preview build", "The fast preview build works now"));
        assert!(!names("Fast preview build", "We talked about the build"));
        assert!(names("Refund window", "the refund window is done"));
        assert!(!names("Go on", "go on"));
    }
}
