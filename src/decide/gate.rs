//! The one gate every action of the autonomous mode goes through. The jobs
//! (talk.rs, jobs.rs) only propose; the gate, in code, decides what
//! happens, in this order:
//!
//! 1. the ledger: an action with a verdict (done, asked, refused, taken
//!    back) is not decided again; one left aside is decided again only when
//!    what it was judged on changed. The model's noise cannot add up: a
//!    question asked every day would sooner or later get one answer over
//!    the line;
//! 2. still to be done: the step still open, the note still there;
//! 3. one thing at a time: an action on what another one in this run, or
//!    a question still waiting, is about, waits;
//! 4. as sure as the model is, against the line learnt from the answers
//!    and the undos of the same question (`Tend::act_for`);
//! 5. the second check: for what is hard to see once done (a step ticked,
//!    a record replaced, a note archived), the same question again in
//!    other words; both must reach the line;
//! 6. the evidence: code must find what backs the action (the step named
//!    where it was finished, a file of the change named in the note);
//!    without it pg asks, never acts;
//! 7. the fuse: a kind of work whose actions were taken back too often
//!    only asks; and at most `DAY` actions a day;
//! 8. then it is done, the intent written first: a pg stopped halfway
//!    leaves an `applying` verdict, said in the brief.

use super::provider::Question;
use super::settings::Mode;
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
    pub check: Option<Check>,
    /// The job proposes it again later (the day's tidying): when the day's
    /// limit or the questions' room is full, it waits instead.
    pub again: bool,
    /// Not worth a question (which folder a note goes in): not sure enough
    /// to act, it is left, and decided again on new input.
    pub quiet: bool,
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
            check: None,
            again: false,
            quiet: false,
        }
    }

    pub fn quiet(mut self) -> Proposal {
        self.quiet = true;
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

    pub fn check(mut self, input: &str, question: Question, inverse: bool) -> Proposal {
        self.check = Some(Check { input: input.to_string(), question, inverse });
        self
    }

    pub fn again(mut self) -> Proposal {
        self.again = true;
        self
    }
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
        // 1. decided before
        if let Some(v) = store::verdict(&self.state, &fp) {
            let settled = match v.status.as_str() {
                "left" | "expired" | "failed" | "moot" => v.seen == seen,
                // what dry mode decided holds only while it is dry
                "dry" => self.settings.mode == Mode::Dry,
                _ => true,
            };
            if settled {
                return Outcome::Known(v.status);
            }
        }
        // 2. still to be done
        if act::applicable(self.project, &p.action).is_err() {
            return Outcome::Moot;
        }
        // 3. one thing at a time
        let target = act::target(&p.action);
        if self.touched.borrow().contains(&target) || self.waiting_targets().contains(&target) {
            return Outcome::Moot;
        }
        self.touched.borrow_mut().insert(target.clone());
        let mut action = p.action.clone();
        action["question"] = Value::String(p.question.to_string());
        action["fp"] = Value::String(fp.clone());
        action["answer"] = Value::String(p.answer.clone());
        // 4. as sure as the model is
        let line = self.act_for(p.question);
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
        // 5. the second check
        if level == Level::Act
            && let Some(c) = &p.check
        {
            let Ok(a) = self.ask(&c.input, std::slice::from_ref(&c.question)) else {
                self.touched.borrow_mut().remove(&target);
                return Outcome::Later;
            };
            let y = a.get(&c.question.key).map_or(0.5, |x| x.yes());
            let second = if c.inverse { 1.0 - y } else { y };
            sure = sure.min(second);
            level = level_of(sure);
        }
        // 6. the evidence, 7. the fuse
        if level == Level::Act && (p.evidence == Evidence::Missing || self.fused(p.job)) {
            level = Level::Ask;
        }
        if level == Level::Ask && p.quiet {
            level = Level::Leave;
        }
        if level == Level::Act && p.again && store::applied_since(&self.state, now() - 86_400) >= DAY {
            self.touched.borrow_mut().remove(&target);
            return Outcome::Later;
        }
        if level == Level::Ask && p.again && store::open_asks(&self.state).len() >= ASKS {
            self.touched.borrow_mut().remove(&target);
            return Outcome::Later;
        }
        let dry = self.settings.mode == Mode::Dry;
        let mut v = Verdict {
            fp: fp.clone(),
            job: p.job.to_string(),
            question: p.question.to_string(),
            by: "model".into(),
            sure,
            seen,
            target: act::describe(&action),
            action: action.to_string(),
            input: self.clean(&p.input),
            instructions: p.instructions.clone(),
            ..Default::default()
        };
        let (outcome, status) = match level {
            _ if dry && level != Level::Leave => {
                v.status = "dry".into();
                (Outcome::Dry, if level == Level::Act { "dry" } else { "dry, would ask" })
            }
            Level::Act => {
                // 8. the intent first
                v.status = "applying".into();
                let _ = store::set_verdict(&self.state, &v);
                match act::apply(self.project, &action) {
                    Ok(_) => {
                        v.status = "applied".into();
                        (Outcome::Done, "applied")
                    }
                    Err(e) => {
                        v.status = "failed".into();
                        (Outcome::Failed(e.to_string()), "failed")
                    }
                }
            }
            Level::Ask => {
                let text = format!("{}?", super::ask_text(&action));
                match store::ask(&self.state, &p.conversation, &text, &action) {
                    Ok(id) => {
                        v.status = "asked".into();
                        v.ask = Some(id);
                        (Outcome::Asked, "asked")
                    }
                    Err(e) => {
                        v.status = "failed".into();
                        (Outcome::Failed(e.to_string()), "failed")
                    }
                }
            }
            Level::Leave => {
                v.status = "left".into();
                (Outcome::Left, "left")
            }
        };
        let _ = store::set_verdict(&self.state, &v);
        let _ = store::log(
            &self.state,
            &store::Logged {
                job: p.job,
                question: p.question,
                model: &self.settings.model,
                sure,
                answer: &p.answer,
                action: action["op"].as_str().unwrap_or(""),
                target: &v.target,
                status,
            },
        );
        outcome
    }

    /// What the questions still waiting are about.
    fn waiting_targets(&self) -> Vec<String> {
        store::open_asks(&self.state).iter().map(|a| act::target(&a.action)).collect()
    }

    /// The fuse: in the last 14 days the user took back a third or more of
    /// what this kind of work did by itself (4 at least): it only asks.
    pub fn fused(&self, job: &str) -> bool {
        fused(&self.state, job)
    }
}

pub fn fused(state: &crate::state::State, job: &str) -> bool {
    let l = store::job_labels(state, job, now() - 14 * 86_400);
    l.applied >= 4 && l.undone * 3 >= l.applied
}

/// The line to act at for a kind of question, from what was learnt:
/// taken back one in five of 5 or more: 0.97; of the questions asked at
/// 0.8 or more and answered (8 or more), nine in ten yes: 0.05 lower (not
/// under 0.85); half or more no: 0.95.
pub fn learnt(act: f64, l: &store::Labels) -> f64 {
    if l.applied >= 5 && l.undone * 5 >= l.applied {
        return act.max(0.97);
    }
    let answered = l.yes + l.no;
    if answered >= 8 {
        if l.yes * 10 >= answered * 9 {
            return (act - 0.05).max(0.85);
        }
        if l.no * 2 >= answered {
            return act.max(0.95);
        }
    }
    act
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
    fn a_step_named() {
        assert!(names("Fast preview build", "The fast preview build works now"));
        assert!(!names("Fast preview build", "We talked about the build"));
        assert!(names("Refund window", "the refund window is done"));
        assert!(!names("Go on", "go on"));
    }
}
