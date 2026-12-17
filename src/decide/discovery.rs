//! Discover by *family*, not a list of release IDs. A provider may list
//! models a key cannot use: only a valid Decisions response earns a cache
//! entry. Pins never fall through to a different model. No project text
//! is sent when refreshing the list or testing a key.

use super::provider::{self, Question, Reply, Trouble};
use super::settings::Settings;
use crate::output::now;
use crate::project::Home;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Instant;

const REFRESH: i64 = 24 * 60 * 60;
const MAX_TRIES: usize = 3;

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 180 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:/~".contains(&b))
}

/// The configured sentinel is not an ID and cannot own evidence.
pub(super) fn concrete(id: &str) -> bool {
    id != "auto" && valid_id(id)
}

pub(super) fn resolved(home: &Home, settings: &Settings, key: &str) -> Option<String> {
    known(home, settings, key).filter(|id| concrete(id))
}

// Keep OpenRouter's existing vendor family; a newer unrelated vendor isn't
// consent to send project data there. Skip preview, aliases and text models.
fn version(provider: &str, id: &str) -> Option<Vec<u32>> {
    if !valid_id(id) {
        return None;
    }
    let prefix = match provider {
        "gemini" => "gemini-decision-",
        "openrouter" => "typesafe/jev-",
        _ => return None,
    };
    id.strip_prefix(prefix)?.split('.').map(|s| s.parse().ok()).collect()
}

fn available(provider: &str, mut list: impl FnMut(&str) -> Result<Value, Trouble>) -> Result<Vec<String>, Trouble> {
    let mut next = String::new();
    let mut models = Vec::new();
    for _ in 0..10 {
        let page = list(&next)?;
        let (items, field) = if provider == "openrouter" { (&page["data"], "id") } else { (&page["models"], "name") };
        for m in items.as_array().into_iter().flatten() {
            let Some(id) = m[field].as_str() else { continue };
            let id = id.strip_prefix("models/").unwrap_or(id);
            if let Some(v) = version(provider, id) {
                models.push((v, id.to_owned()));
            }
        }
        let cursor = page["nextPageToken"].as_str().unwrap_or("");
        if cursor.is_empty() {
            models.sort_unstable_by(|a, b| b.cmp(a));
            models.dedup();
            return Ok(models.into_iter().map(|(_, id)| id).collect());
        }
        if cursor == next || cursor.len() > 4096 {
            break;
        }
        next = cursor.into();
    }
    Err(Trouble::Later("incomplete model list".into()))
}

/// A local, provider-specific cache. Replacing an environment key or
/// switching a test endpoint must not reuse another account's discovery.
pub(super) fn scope(provider: &str, key: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"pg decision cache\0");
    h.update(provider);
    h.update([0]);
    h.update(std::env::var("PARAGMA_DECIDE_URL").unwrap_or_default());
    h.update([0]);
    h.update(std::env::var("PARAGMA_DECIDE_FAKE").unwrap_or_default());
    h.update([0]);
    h.update(key);
    format!("{:x}", h.finalize())
}

fn file(home: &Home, provider: &str) -> PathBuf {
    home.root.join(format!(".decision-{provider}.json"))
}

#[derive(Debug)]
struct Cached {
    id: String,
    at: i64,
    fallback: bool,
}

fn cached(home: &Home, provider: &str, key: &str) -> Option<Cached> {
    let bytes = std::fs::read(file(home, provider)).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    if v["scope"] != scope(provider, key) {
        return None;
    }
    let id = v["id"].as_str()?;
    version(provider, id)?;
    Some(Cached { id: id.to_string(), at: v["at"].as_i64()?, fallback: v["fallback"].as_bool().unwrap_or_default() })
}

impl Cached {
    fn fresh(&self) -> bool {
        (0..REFRESH).contains(&now().saturating_sub(self.at))
    }
}

fn remember(home: &Home, provider: &str, key: &str, model: &str, fallback: bool) {
    let path = file(home, provider);
    let data = json!({"id":model,"at":now(),"scope":scope(provider,key),"fallback":fallback});
    if crate::project::files::write_atomic(&path, data.to_string().as_bytes()).is_ok() {
        crate::project::env::private_file(&path);
    }
}

/// No requests on a status, doctor or settings read.
pub fn status(home: &Home, s: &Settings, key: Option<&str>) -> String {
    if s.model != "auto" {
        return format!("{} (pinned)", s.model);
    }
    match key.and_then(|k| cached(home, &s.provider, k)) {
        Some(c) if !c.fresh() => format!("{} (auto, refresh due)", c.id),
        Some(c) if c.fallback => format!("{} (auto, newer model declined or missing from list)", c.id),
        Some(c) => format!("{} (auto)", c.id),
        None => "auto (not verified yet; pg setup --model auto)".into(),
    }
}

/// In fake runs, skip both discovery and its cache, even with a real key present.
fn fake() -> bool {
    std::env::var_os("PARAGMA_DECIDE_FAKE").is_some_and(|v| !v.is_empty())
}

/// A cached decision is only reusable for the same provider and resolved model.
pub fn known(home: &Home, s: &Settings, key: &str) -> Option<String> {
    if s.model != "auto" || fake() {
        return Some(s.model.clone());
    }
    cached(home, &s.provider, key).filter(|c| c.fresh()).map(|c| c.id)
}

#[derive(Clone, Copy)]
pub enum Use<'a> {
    Setup,
    Work(WorkUse<'a>),
}

#[derive(Clone, Copy)]
pub struct WorkUse<'a> {
    pub before_request: &'a dyn Fn() -> Result<(), Trouble>,
    pub verified: &'a dyn Fn(&str, &Reply) -> Result<(), Trouble>,
}

impl Use<'_> {
    fn allow_request(self) -> Result<(), Trouble> {
        match self {
            Self::Work(work) => (work.before_request)(),
            Self::Setup => Ok(()),
        }
    }
}

/// Use a single deadline for catalogue + candidate calls. On a busy or
/// unavailable service do not fan out retries or bypass rate limits.
pub fn ask(
    home: &Home,
    s: &Settings,
    key: &str,
    input: &str,
    qs: &[Question],
    secs: u32,
    kind: Use<'_>,
) -> Result<(String, Reply), Trouble> {
    if !valid_id(&s.model) {
        return Err(Trouble::Bad("invalid model ID; pg setup --model auto or a model ID".into()));
    }
    let start = Instant::now();
    let left = || {
        let remaining = u64::from(secs).saturating_sub(start.elapsed().as_secs());
        if remaining == 0 { Err(Trouble::Later("decision request timed out".into())) } else { Ok(remaining as u32) }
    };
    let send = |id: &str| {
        kind.allow_request()?;
        let mut selected = s.clone();
        selected.model = id.into();
        provider::ask_within(&selected, key, input, qs, left()?)
    };
    if s.model != "auto" || fake() || qs.is_empty() {
        return send(&s.model).map(|r| (s.model.clone(), r));
    }
    let old = cached(home, &s.provider, key);
    let mut failed = None;
    if !matches!(kind, Use::Setup)
        && let Some(c) = &old
        && c.fresh()
    {
        match send(&c.id) {
            Err(Trouble::Model(_)) => failed = Some(c.id.as_str()),
            r => return r.map(|r| (c.id.clone(), r)),
        }
    }
    let catalogue = available(&s.provider, |page| {
        kind.allow_request()?;
        provider::catalogue(&s.provider, key, page, left()?.min(8))
    });
    let (ids, stale) = match catalogue {
        Ok(ids) if !ids.is_empty() => (ids, false),
        // In particular, never turn a rate limit into an extra POST.
        Err(e) => return Err(e),
        _ if let Some(c) = old.as_ref().filter(|_| failed.is_none()) => (vec![c.id.clone()], true),
        _ => return Err(Trouble::Model("no compatible Decision model listed; use pg setup --model ID".into())),
    };
    for (rank, id) in ids
        .into_iter()
        .filter(|id| Some(id.as_str()) != failed)
        .take(MAX_TRIES - usize::from(failed.is_some()))
        .enumerate()
    {
        // The provider's list alone grants neither access nor confidence
        // in a compatible response. Verify a new identity with no project
        // payload, under the same account and request limits.
        if let Use::Work(work) = kind
            && old.as_ref().is_none_or(|cached| cached.id != id)
        {
            kind.allow_request()?;
            let probe_settings = Settings { model: id.clone(), ..s.clone() };
            let neutral = super::questions::only_ack("t");
            match provider::ask_within(&probe_settings, key, "ok", &[neutral], left()?) {
                Ok(reply) => {
                    (work.verified)(&id, &reply)?;
                    remember(home, &s.provider, key, &id, stale || failed.is_some() || rank > 0);
                }
                Err(Trouble::Model(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        match send(&id) {
            Ok(r) => {
                remember(home, &s.provider, key, &id, stale || failed.is_some() || rank > 0);
                return Ok((id, r));
            }
            Err(Trouble::Model(_)) => continue,
            Err(e) => return Err(e),
        }
    }
    Err(Trouble::Model("no accessible Decision model verified; check key permissions or pg setup --model ID".into()))
}

/// One small request with the key: works, or why not.
pub fn test_key(home: &crate::project::Home, s: &Settings, key: &str) -> (bool, String) {
    if Settings::load(home).binding_pending() {
        return (false, super::settings::RECOVER_BINDING.into());
    }
    let q = crate::decide::questions::only_ack("t");
    // "--autonomy-key -AQ...": the dash went into the key
    let dash = if key.starts_with('-') && key.len() > 1 {
        " (it starts with \"-\", taken as part of the key: give the key without it, or \"-\" alone and paste it)"
    } else {
        ""
    };
    let reply = ask(home, s, key, "ok", &[q, crate::decide::questions::kind_of_write("kind")], 20, Use::Setup);
    let ok = reply.is_ok();
    let message = match reply {
        Ok((model, _)) => format!("the key works ({model} answered)"),
        Err(Trouble::PolicyChanged) => "the Decision settings changed; run setup again".into(),
        Err(Trouble::Budget) => "the project's Decision budget is exhausted".into(),
        Err(crate::decide::provider::Trouble::Model(e)) => format!("model not verified: {e}"),
        Err(crate::decide::provider::Trouble::Key(e)) => format!("the key does not work{dash}: {e}"),
        Err(crate::decide::provider::Trouble::Later(e)) => format!("could not test the key now: {e}"),
        Err(crate::decide::provider::Trouble::Bad(e)) => format!("the provider refused the test{dash}: {e}"),
    };
    (ok, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalogue_orders_versions_numerically_without_switching_family() {
        let ids = available("gemini", |token| {
            Ok(if token.is_empty() {
                json!({"models":[{"name":"models/gemini-decision-2"},{"name":"models/gemini-decision-1"},
                {"name":"models/gemini-decision-99-preview"},{"name":"models/chat-99"}],"nextPageToken":"p2"})
            } else {
                assert_eq!(token, "p2");
                json!({"models":[{"name":"models/gemini-decision-10"},{"name":"models/gemini-decision-2"}]})
            })
        })
        .unwrap();
        assert_eq!(ids, ["gemini-decision-10", "gemini-decision-2", "gemini-decision-1"]);
        let ids = available("openrouter", |_| {
            Ok(json!({"data":[{"id":"typesafe/jev-1.9"},
            {"id":"typesafe/jev-1.14"},{"id":"vendor/jev-2"},{"id":"typesafe/jev-1.99:free"}]}))
        })
        .unwrap();
        assert_eq!(ids, ["typesafe/jev-1.14", "typesafe/jev-1.9"]);
    }

    #[test]
    fn broken_cursor_does_not_return_an_incomplete_list() {
        assert!(available("gemini", |_| Ok(json!({"nextPageToken":"again"}))).is_err());
    }

    #[test]
    fn verified_selection_is_scoped_and_never_contains_a_secret() {
        let tmp = tempfile::tempdir().unwrap();
        let h = Home { root: tmp.path().to_owned() };
        remember(&h, "gemini", "synthetic-value", "gemini-decision-2", false);
        assert_eq!(cached(&h, "gemini", "synthetic-value").unwrap().id, "gemini-decision-2");
        assert!(cached(&h, "gemini", "another-value").is_none());
        assert!(!std::fs::read_to_string(file(&h, "gemini")).unwrap().contains("synthetic-value"));
    }
}
