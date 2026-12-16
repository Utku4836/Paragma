//! A layered action may outlive the tend that proposed it: a reviewer can
//! time out *after* the job was consumed or the conversation cursor moved.
//! Keep just enough in the local staged row to review again, not permission
//! to apply. A later review still passes the gates and writes its intent.

use super::{ASKS, DAY, FACTS, Mode, Proposal, REVIEW, REVIEW_ASK, Tend, Verdict, act, hash, now, store};
use crate::decide::{
    Request, ask_text, discovery, questions,
    settings::{self, Settings},
};
use crate::project::Project;
use anyhow::{Result, ensure};
use serde_json::{Value, json};

const BATCH: usize = 12;
const EXPIRES: i64 = 86_400;

pub struct Staged {
    verdict: Verdict,
    action: Value,
    review: Value,
}

// Changes in the worker, reviewer, data permissions, thresholds or keys
// invalidate old evidence. Neither key is stored in the row.
fn policy(s: &Settings, key: &str, reviewer: &Settings, other_key: &str) -> String {
    hash(&format!(
        "{:?}",
        (
            discovery::scope(&s.provider, key),
            &s.model,
            discovery::scope(&reviewer.provider, other_key),
            &reviewer.model,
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

// The action's subject, not the whole project. For steps we check the
// named step in applicable(), so ticking one doesn't invalidate its peers.
fn snapshot(project: &Project, a: &Value) -> Option<String> {
    let digest = |rel: &str| crate::project::files::read_text(&project.note_file(rel)).ok().map(|s| hash(&s));
    match a["op"].as_str()? {
        "file" => digest(a["inbox"].as_str()?),
        "move" | "archive" | "split" | "relink" | "mark" => digest(a["rel"].as_str()?),
        "retire" | "over" => {
            let index = crate::index::Index::open(project).ok()?;
            let record = |k: &str| digest(&index.note_by_ref(a[k].as_str()?).ok()??.path);
            if a["op"] == "over" { record("id") } else { Some(format!("{}:{}", record("old")?, record("new")?)) }
        }
        _ => Some(String::new()),
    }
}

impl Tend<'_> {
    fn reviewer(&self, s: &Settings) -> (Settings, String) {
        let reviewer = s.second(self.home).unwrap_or_else(|| s.clone());
        let key = settings::key(self.home, reviewer.key_var()).unwrap_or_default();
        (reviewer, key)
    }

    fn current_policy(&self) -> Option<String> {
        let s = Settings::load(self.home);
        if !s.layered || !matches!(s.mode, Mode::On | Mode::Now) || s.projects_off.contains(&self.project.name) {
            return None;
        }
        let (reviewer, key) = self.reviewer(&s);
        let worker = settings::key(self.home, s.key_var())?;
        Some(policy(&s, &worker, &reviewer, &key))
    }

    pub(super) fn stage(&self, mut v: Verdict, action: Value, p: &Proposal) -> Result<()> {
        let (reviewer, key) = self.reviewer(&self.settings);
        let evidence = snapshot(self.project, &action);
        ensure!(evidence.is_some(), "action subject is unavailable");
        let review = json!({
            "policy":policy(&self.settings,&self.key,&reviewer,&key),
            "subject":evidence,
            "conversation":p.conversation,
            "say":p.say.as_deref().map(|s|self.clean(s)),
            "input":crate::output::clip(&v.input,1500),
            "instructions":self.clean(&v.instructions),
            "quiet":p.quiet,
        });
        let mut durable = action.clone();
        durable["_review"] = review.clone();
        v.status = "staged".into();
        v.at = now();
        store::set_verdict(&self.state, &Verdict { action: durable.to_string(), ..v.clone() })?;
        self.logged(p, &v, "staged");
        self.staged.borrow_mut().push(Staged { verdict: v, action, review });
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
                || !review.is_object()
                || act::fingerprint(&action) != fp
                || !(0..EXPIRES).contains(&now().saturating_sub(verdict.at))
                || !self.touched.borrow_mut().insert(act::target(&action))
            {
                self.discard(verdict)?;
                continue;
            }
            self.staged.borrow_mut().push(Staged { verdict, action, review });
        }
        Ok(())
    }

    fn discard(&self, mut v: Verdict) -> Result<()> {
        v.status = "moot".into();
        v.seen.clear();
        store::set_verdict(&self.state, &v)
    }

    fn eligible(&self, s: &Staged, policy: Option<&str>) -> bool {
        let a = &s.action;
        policy.is_some()
            && s.review["policy"].as_str() == policy
            && s.review["subject"].as_str().is_some_and(|digest| snapshot(self.project, a).as_deref() == Some(digest))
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
        let staged = std::mem::take(&mut *self.staged.borrow_mut());
        if staged.is_empty() {
            return Ok(());
        }
        let (settings, key) = self.reviewer(&self.settings);
        if key.is_empty() {
            return Ok(());
        }
        let expected = policy(&self.settings, &self.key, &settings, &key);
        for batch in staged.chunks(BATCH) {
            let current = self.current_policy();
            let mut chunk = Vec::new();
            for s in batch {
                if current.as_deref() == Some(&expected) && self.eligible(s, current.as_deref()) {
                    chunk.push(s);
                } else {
                    self.discard(s.verdict.clone())?;
                }
            }
            if chunk.is_empty() {
                continue;
            }
            if store::applied_since(&self.state, now() - 86_400) >= DAY {
                break;
            }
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
            let Ok(answers) = self.ask_as(&settings, &key, &input, &qs, Request::Review) else {
                break;
            };
            // A person or another session may have edited the note, taken
            // the step or disabled the mode while we waited for the reply.
            self.taken.borrow_mut().take();
            let current = self.current_policy();
            for (i, s) in chunk.iter().enumerate() {
                if !self.eligible(s, current.as_deref()) {
                    self.discard(s.verdict.clone())?;
                    continue;
                }
                let right = answers.get(&format!("a{}", i + 1)).map_or(0.0, |a| a.yes());
                let mistake = answers.get(&format!("m{}", i + 1)).map_or(1.0, |a| a.yes());
                let y = right.min(1.0 - mistake);
                let mut v = Verdict { second: y, ..s.verdict.clone() };
                let conversation = s.review["conversation"].as_str().unwrap_or_default();
                if y >= REVIEW && !self.burst(&v.job, &v.question) {
                    if store::applied_since(&self.state, now() - 86_400) >= DAY {
                        return Ok(());
                    }
                    self.apply_now(v, &s.action, conversation, s.review["say"].as_str(), None);
                } else if y >= REVIEW_ASK && FACTS.contains(&v.question.as_str()) {
                    self.wait_for_evidence(v, &s.action, &s.verdict.job);
                } else if y >= REVIEW_ASK && s.review["quiet"] != true {
                    if store::open_asks(&self.state).len() >= ASKS {
                        continue;
                    }
                    let text = format!("{}?", ask_text(&s.action));
                    let id = store::ask(&self.state, conversation, &text, &s.action)?;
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
