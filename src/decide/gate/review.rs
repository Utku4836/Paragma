//! A layered action may outlive the tend that proposed it: a reviewer can
//! time out *after* the original job left the local queue.
//! Keep just enough in the local staged row to review again, not permission
//! to apply. A later review still passes the gates and writes its intent.

use super::{ASKS, DAY, FACTS, Mode, Proposal, REVIEW, REVIEW_ASK, Tend, Verdict, act, hash, now, store};
use crate::decide::{
    Request, ask_text, discovery, questions,
    settings::{self, Settings},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

const BATCH: usize = 12;
const EXPIRES: i64 = 86_400;

pub struct Staged {
    verdict: Verdict,
    action: Value,
    review: Value,
    durable: String,
}

struct Policy {
    signature: String,
    reviewer: Settings,
    key: String,
    model: Option<String>,
}

// Changes in the worker, reviewer, data permissions, thresholds or keys
// invalidate old evidence. Neither key is stored in the row.
fn policy(s: &Settings, key: &str, worker: &str, reviewer: &Settings, other_key: &str) -> String {
    hash(&format!(
        "{:?}",
        (
            "review-v4",
            (discovery::scope(&s.provider, key), &s.model, worker),
            (discovery::scope(&reviewer.provider, other_key), &reviewer.model),
            &s.allowed,
            &s.jobs_off,
            &s.projects_off,
            s.act,
            s.ask,
            s.layered,
            s.token_cap,
            questions::VERSION,
        )
    ))
}

fn matches_policy(review: &Value, current: &Policy, bound: bool) -> bool {
    review["policy"].as_str() == Some(&current.signature)
        && match review.get("reviewer") {
            Some(Value::Null) => !bound,
            Some(Value::String(id)) => current.model.as_ref() == Some(id) && discovery::concrete(id),
            _ => false,
        }
}

fn durable_action(action: &Value, review: &Value) -> String {
    let mut durable = action.clone();
    durable["_review"] = review.clone();
    durable.to_string()
}

// Pass the original evidence, never a fresh substitute, through both
// automatic execution and questions answered much later. The receiving
// writer checks it inside the same lock as the mutation.
fn reviewed_action(action: &Value, review: &Value) -> Result<Value> {
    let mut action = action.clone();
    action["_review_subject"] = review.get("subject").ok_or_else(|| anyhow::anyhow!("missing review subject"))?.clone();
    Ok(action)
}

impl Tend<'_> {
    fn reviewer(&self, s: &Settings) -> (Settings, String) {
        let reviewer = s.second(self.home).unwrap_or_else(|| s.clone());
        let key = settings::key(self.home, reviewer.key_var()).unwrap_or_default();
        (reviewer, key)
    }

    fn current_policy(&self) -> Option<Policy> {
        let s = Settings::load(self.home);
        if !s.layered || !matches!(s.mode, Mode::On | Mode::Now) || s.projects_off.contains(&self.project.name) {
            return None;
        }
        let (reviewer, key) = self.reviewer(&s);
        if key.is_empty() {
            return None;
        }
        let worker_key = settings::key(self.home, s.key_var())?;
        let worker = discovery::resolved(self.home, &s, &worker_key)?;
        let signature = policy(&s, &worker_key, &worker, &reviewer, &key);
        let model = discovery::resolved(self.home, &reviewer, &key);
        Some(Policy { signature, reviewer, key, model })
    }

    pub(super) fn stage(&self, mut v: Verdict, action: Value, p: &Proposal) -> Result<()> {
        let (reviewer, key) = self.reviewer(&self.settings);
        let evidence = act::review_subject(self.project, &action);
        ensure!(evidence.is_some(), "action subject is unavailable");
        ensure!(
            !key.is_empty() && !v.calibration.is_empty() && discovery::concrete(&v.worker_model),
            "cannot certify the worker or reviewer for this proposal"
        );
        let review = json!({
            "policy":policy(&self.settings,&self.key,&v.worker_model,&reviewer,&key),
            "reviewer":discovery::resolved(self.home,&reviewer,&key),
            "subject":evidence,
            "conversation":p.conversation,
            "say":p.say.as_deref().map(|s|self.clean(s)),
            "input":crate::output::clip(&v.input,1500),
            "instructions":self.clean(&v.instructions),
            "quiet":p.quiet,
        });
        let durable = durable_action(&action, &review);
        v.status = "staged".into();
        v.at = now();
        store::set_verdict(&self.state, &Verdict { action: durable.clone(), ..v.clone() })?;
        self.logged(p, &v, "staged");
        self.staged.borrow_mut().push(Staged { verdict: v, action, review, durable });
        Ok(())
    }

    /// Rehydrate oldest first; no pre-upgrade or malformed row has an
    /// implicit approval. Only a new proposal can replace such a row.
    pub fn resume_reviews(&self) -> Result<()> {
        if self.settings.mode == Mode::Dry {
            return Ok(());
        }
        for (fp, text, _) in store::with_status(&self.state, "staged", 0) {
            let Some(mut verdict) = store::verdict(&self.state, &fp) else { continue };
            let mut action: Value = serde_json::from_str(&text).unwrap_or_default();
            let review = action.as_object_mut().and_then(|v| v.remove("_review")).unwrap_or_default();
            verdict.action = action.to_string();
            verdict.input = review["input"].as_str().unwrap_or("").to_string();
            verdict.instructions = review["instructions"].as_str().unwrap_or("").to_string();
            if !self.settings.layered
                || crate::decide::retired_job(&verdict.job)
                || !review.is_object()
                || act::fingerprint(&action) != fp
                || !(0..EXPIRES).contains(&now().saturating_sub(verdict.at))
                || !self.touched.borrow_mut().insert(act::target(&action))
            {
                self.discard(verdict)?;
                continue;
            }
            self.staged.borrow_mut().push(Staged { verdict, action, review, durable: text });
        }
        Ok(())
    }

    fn discard(&self, mut v: Verdict) -> Result<()> {
        v.status = "moot".into();
        v.seen.clear();
        store::set_verdict(&self.state, &v)
    }

    fn eligible(&self, s: &Staged, policy: Option<&Policy>, bound: bool) -> bool {
        let a = &s.action;
        policy.is_some_and(|current| matches_policy(&s.review, current, bound))
            && s.review
                .get("subject")
                .is_some_and(|subject| act::review_subject(self.project, a).as_ref() == Some(subject))
            && act::applicable(self.project, a).is_ok()
            && !self.waiting_targets().contains(&act::target(a))
            && !self.fused(&s.verdict.job)
            && !self.failed_test()
            && !(a["op"] == "close_step"
                && self
                    .taken_by(a["text"].as_str().unwrap_or_default())
                    .is_some_and(|by| s.review["conversation"] != by))
    }

    /// Ask both ways in a single request; a missing answer never grants
    /// permission. Resume after backoff, without repeating the worker.
    pub fn review(&self) -> Result<()> {
        let mut staged = std::mem::take(&mut *self.staged.borrow_mut());
        for batch in staged.chunks_mut(BATCH) {
            let mut current = self.current_policy();
            let mut eligible = Vec::new();
            for s in batch {
                if self.eligible(s, current.as_ref(), false) {
                    eligible.push(s);
                } else {
                    self.discard(s.verdict.clone())?;
                }
            }
            if eligible.is_empty() {
                continue;
            }
            if store::applied_since(&self.state, now() - 86_400) >= DAY {
                break;
            }
            if let Some(p) = &current
                && p.model.is_none()
            {
                // An independent auto reviewer may never have been used.
                // Establish its identity without any project material. This
                // obeys the same pause and token cap as an actual review.
                let q = questions::only_ack("reviewer");
                if self.ask_as(&p.reviewer, &p.key, "ok", &[q], Request::Review).is_err() {
                    break; // the unbound rows remain durable
                }
                current = self.current_policy();
            }
            let Some(p) = current.as_ref() else {
                for s in eligible {
                    self.discard(s.verdict.clone())?;
                }
                continue;
            };
            let Some(model) = &p.model else { break };
            let mut chunk = Vec::new();
            for s in eligible {
                if !self.eligible(s, Some(p), false) {
                    self.discard(s.verdict.clone())?;
                    continue;
                }
                if s.review["reviewer"].is_null() {
                    s.review["reviewer"] = Value::String(model.clone());
                    let updated = durable_action(&s.action, &s.review);
                    if !store::bind_reviewer(&self.state, &s.verdict.fp, &s.durable, &updated)? {
                        continue;
                    }
                    s.durable = updated;
                }
                chunk.push(s);
            }
            if chunk.is_empty() {
                continue;
            }
            // Never follow a different fallback with this batch's evidence.
            let settings = Settings { model: model.clone(), ..p.reviewer.clone() };
            let mut input = String::from(
                "Actions a memory tool means to take on a software project's memory, each with why and what it was judged on.\n\n",
            );
            for (i, s) in chunk.iter().enumerate() {
                input.push_str(&format!(
                    "Action {}: {}.\nWhy: {}\nJudged on:\n{}\n\n",
                    i + 1,
                    ask_text(&s.action).trim_end_matches('?'),
                    s.verdict.reason,
                    s.review["input"].as_str().unwrap_or_default()
                ));
            }
            let mut qs: Vec<_> = (1..=chunk.len()).map(|i| questions::action_right(&format!("a{i}"), i)).collect();
            qs.extend((1..=chunk.len()).map(|i| questions::action_mistake(&format!("m{i}"), i)));
            let Ok(answers) = self.ask_as(&settings, &p.key, &input, &qs, Request::Review) else {
                break;
            };
            // A person or another session may have edited the note, taken
            // the step or disabled the mode while we waited for the reply.
            self.taken.borrow_mut().take();
            let current = self.current_policy();
            for (i, s) in chunk.iter().enumerate() {
                if !self.eligible(s, current.as_ref(), true) {
                    self.discard(s.verdict.clone())?;
                    continue;
                }
                let right = answers.get(&format!("a{}", i + 1)).map_or(0.0, |a| a.yes());
                let mistake = answers.get(&format!("m{}", i + 1)).map_or(1.0, |a| a.yes());
                let y = right.min(1.0 - mistake);
                let action = reviewed_action(&s.action, &s.review)?;
                let mut v = Verdict { second: y, action: action.to_string(), ..s.verdict.clone() };
                let conversation = s.review["conversation"].as_str().unwrap_or_default();
                if y >= REVIEW && !self.burst(&v.job, &v.question) {
                    if store::applied_since(&self.state, now() - 86_400) >= DAY {
                        return Ok(());
                    }
                    self.apply_now(v, &action, conversation, s.review["say"].as_str(), None);
                } else if y >= REVIEW_ASK && FACTS.contains(&v.question.as_str()) {
                    self.wait_for_evidence(v, &s.action, &s.verdict.job);
                } else if y >= REVIEW_ASK && s.review["quiet"] != true {
                    if store::open_asks(&self.state).len() >= ASKS {
                        continue;
                    }
                    let text = format!("{}?", ask_text(&s.action));
                    let id = store::ask(&self.state, conversation, &text, &action)?;
                    v.status = "asked".into();
                    v.ask = Some(id);
                    store::set_verdict(&self.state, &v)?;
                    self.log_verdict(&v.job, &v, &s.action, "asked by the reviewer");
                } else {
                    v.status = "left".into();
                    store::set_verdict(&self.state, &v)?;
                    self.log_verdict(&v.job, &v, &s.action, "stopped by the reviewer");
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Home;
    use crate::state::State;

    #[test]
    fn approved_subject_survives_the_gap_before_apply_and_a_deferred_answer() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = Home { root: tmp.path().to_owned() };
        let project = home.create_project("subject-fixture")?;
        let state = State::open(&project)?;
        let rel = "reviewed.md";
        let file = project.note_file(rel);
        crate::cli::write::write_note(&project, rel, "Reviewed first draft", false)?;
        let action = json!({"op":"move","rel":rel,"to":"moved.md"});
        let review = json!({"subject":act::review_subject(&project,&action).expect("review fixture")});
        let approved = reviewed_action(&action, &review)?;
        assert!(reviewed_action(&action, &json!({})).is_err());
        assert_eq!(act::review_subject(&project, &action).as_ref(), review.get("subject"));
        let id = store::ask(&state, "fixture", "Move reviewed draft?", &approved)?;
        assert_eq!(store::open_asks(&state)[0].action, approved);
        // Another pg writer saves immediately after final review.
        crate::cli::write::write_note(&project, rel, "A later edit", true)?;
        let changed = std::fs::read(&file)?;
        assert!(act::apply(&project, &approved).is_err());
        assert_eq!(std::fs::read(&file)?, changed);
        assert!(!project.note_file("moved.md").exists());
        assert!(crate::decide::answer(&home, &project, id, true, None)?.contains("nothing left to do"));
        assert!(store::open_asks(&state).is_empty());
        assert_eq!(std::fs::read(&file)?, changed);
        // A newly reviewed exact revision can still be moved and undone.
        let review = json!({"subject":act::review_subject(&project, &action).unwrap()});
        let undo = act::apply(&project, &reviewed_action(&action, &review)?)?;
        assert!(!file.exists());
        act::undo(&project, &undo.to_string())?;
        assert_eq!(std::fs::read(&file)?, changed);
        Ok(())
    }

    #[test]
    fn retired_conversation_question_does_not_authorize_later_memory_write() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = Home { root: tmp.path().to_owned() };
        let project = home.create_project("retired-fixture")?;
        let state = State::open(&project)?;
        let action = json!({"op":"move","rel":"draft.md","to":"moved.md"});
        crate::cli::write::write_note(&project, "draft.md", "Seed note", false)?;
        let id = store::ask(&state, "fixture", "Move existing draft?", &action)?;
        let verdict = Verdict {
            fp: act::fingerprint(&action),
            job: "listen".into(),
            status: "asked".into(),
            ask: Some(id),
            action: action.to_string(),
            ..Default::default()
        };
        store::set_verdict(&state, &verdict)?;
        assert!(crate::decide::answer(&home, &project, id, true, None)?.contains("save any chosen memory explicitly"));
        assert_eq!(store::verdict(&state, &verdict.fp).unwrap().status, "moot");
        assert!(store::open_asks(&state).is_empty());
        assert!(project.note_file("draft.md").exists());
        assert!(!project.note_file("moved.md").exists());
        Ok(())
    }

    #[test]
    fn durable_review_cannot_follow_a_changed_worker_or_reviewer() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = Home { root: tmp.path().to_owned() };
        let project = home.create_project("review-fixture")?;
        let state = State::open(&project)?;
        let worker = Settings { model: "auto".into(), ..Settings::load(&home) };
        let reviewer = Settings { provider: "openrouter".into(), ..worker.clone() };
        let policies = |worker_id, reviewer_id: Option<&str>| Policy {
            signature: policy(&worker, "worker-fixture", worker_id, &reviewer, "review-fixture"),
            reviewer: reviewer.clone(),
            key: "review-fixture".into(),
            model: reviewer_id.map(str::to_owned),
        };
        let original = policies("gemini-decision-1", Some("typesafe/jev-1.1"));
        let v = Verdict { fp: "fixture".into(), status: "staged".into(), ..Default::default() };
        let action = json!({"op":"mark","rel":"example.md"});
        let unknown = json!({"policy":original.signature,"reviewer":null});
        let bound = json!({"policy":original.signature,"reviewer":"typesafe/jev-1.1"});
        let signature_only = json!({"policy":original.signature});
        let before = durable_action(&action, &unknown);
        let after = durable_action(&action, &bound);
        store::set_verdict(&state, &Verdict { action: before.clone(), ..v.clone() })?;
        assert!(matches_policy(&unknown, &original, false));
        assert!(!matches_policy(&unknown, &original, true));
        assert!(!matches_policy(&signature_only, &original, false));
        assert!(store::bind_reviewer(&state, &v.fp, &before, &after)?);
        assert!(!store::bind_reviewer(&state, &v.fp, &before, &after)?);
        assert!(!after.contains("worker-fixture") && !after.contains("review-fixture"));
        drop(state);
        let state = State::open(&project)?;
        let saved: Value = serde_json::from_str(&store::verdict(&state, &v.fp).unwrap().action)?;
        let review = &saved["_review"];
        assert!(matches_policy(review, &original, true));
        assert!(!matches_policy(review, &policies("gemini-decision-2", Some("typesafe/jev-1.1")), true));
        assert!(!matches_policy(review, &policies("gemini-decision-1", Some("typesafe/jev-1.2")), false));
        assert!(!matches_policy(review, &policies("gemini-decision-1", None), false));
        Ok(())
    }
}
