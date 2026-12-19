//! Bounded coalescing of per-scope idle checks. Never stores authorization
//! decisions, notes, OAuth results or credentials. A grant is rechecked on
//! every request before it can use this cache.
use super::{
    auth::{self, Client, Config},
    binding::Candidate,
    store::Summary,
};
use anyhow::{Context, Result, bail};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const FRESH: Duration = Duration::from_secs(14);
const MAX_KEYS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    id: u64,
    owner: u64,
    source: Option<u64>,
    repository: String,
    source_name: Option<String>,
    user: bool,
    /// Current private input identities, hashed rather than stored. A
    /// rotation cannot carry a metadata result into a different credential.
    credential_generation: Option<String>,
}

impl Key {
    pub fn new(config: &Config, client: &Client, user: bool, candidate: &Candidate) -> Result<Self> {
        let credential_generation = if let Some(gh) = &config.github {
            let credentials = gh.credentials(!user)?;
            let key = auth::read_credential(&gh.storage_key_file)?;
            Some(crate::project::files::digest(
                format!(
                    "{}\0{}\0{key}\0{}",
                    credentials.destination,
                    credentials.source_metadata.as_deref().unwrap_or_default(),
                    if user { "" } else { &config.project_installation_generation }
                )
                .as_bytes(),
            ))
        } else {
            None
        };
        Ok(Self {
            id: candidate.id,
            owner: candidate.owner,
            source: candidate.source,
            repository: candidate.repository.clone(),
            source_name: if user { None } else { client.project_source_repository.clone() },
            user,
            credential_generation,
        })
    }
}

#[derive(Clone)]
pub struct Probe {
    pub provider_tip: Option<String>,
    pub etag: Option<String>,
    pub brief: Summary,
}

#[derive(Debug)]
pub struct ProviderBackoff(pub Duration);
impl std::fmt::Display for ProviderBackoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "provider requested retry later")
    }
}
impl std::error::Error for ProviderBackoff {}

pub fn retry_delay(err: &anyhow::Error) -> Option<Duration> {
    err.chain().find_map(|source| source.downcast_ref::<ProviderBackoff>().map(|v| v.0))
}

#[derive(Default)]
struct Entry {
    last: Option<Probe>,
    fresh_until: Option<Instant>,
    retry: Option<Instant>,
    failures: u8,
}

#[derive(Default)]
pub struct Idle(Mutex<HashMap<Key, Arc<Mutex<Entry>>>>);

impl Idle {
    pub fn inspect(&self, key: Key, refresh: impl FnOnce(Option<&Probe>) -> Result<Probe>) -> Result<Summary> {
        self.inspect_at(key, Instant::now(), refresh)
    }

    fn inspect_at(
        &self,
        key: Key,
        now: Instant,
        refresh: impl FnOnce(Option<&Probe>) -> Result<Probe>,
    ) -> Result<Summary> {
        let entry = {
            let mut entries = self.0.lock().ok().context("idle cache unavailable")?;
            if entries.len() >= MAX_KEYS && !entries.contains_key(&key) {
                // Capacity is bounded even across rotations and rebindings.
                // Do not evict a scope while another worker is refreshing it.
                let inactive = entries.iter().find(|(_, v)| Arc::strong_count(v) == 1).map(|(k, _)| k.clone());
                if let Some(inactive) = inactive {
                    entries.remove(&inactive);
                } else {
                    bail!("too many active idle scopes")
                }
            }
            Arc::clone(entries.entry(key).or_default())
        };
        let mut e = entry.lock().ok().context("idle scope unavailable")?;
        if let Some(until) = e.retry.filter(|until| now < *until) {
            return Err(ProviderBackoff(until.duration_since(now)).into());
        }
        if e.fresh_until.is_some_and(|until| now < until)
            && let Some(last) = &e.last
        {
            return Ok(last.brief.clone());
        }
        let started = Instant::now();
        let answer = refresh(e.last.as_ref());
        let completed = now + started.elapsed();
        match answer {
            Ok(value) => {
                let summary = value.brief.clone();
                e.last = Some(value);
                e.fresh_until = Some(completed + FRESH);
                e.retry = None;
                e.failures = 0;
                Ok(summary)
            }
            Err(err) => {
                e.last = None;
                e.fresh_until = None;
                e.failures = e.failures.saturating_add(1);
                let local = Duration::from_secs((8 << e.failures.min(4)).min(128));
                let provider = retry_delay(&err).unwrap_or_default();
                e.retry = Some(completed + local.max(provider));
                Err(err)
            }
        }
    }

    pub fn invalidate(&self, id: u64) {
        // Drop only freshness, keeping the last immutable reference for
        // comparison after a verified scoped write. Preserve provider backoff.
        let values = self.0.lock().ok().map(|entries| {
            entries.iter().filter(|(key, _)| key.id == id).map(|(_, e)| Arc::clone(e)).collect::<Vec<_>>()
        });
        if let Some(values) = values {
            for entry in values {
                if let Ok(mut entry) = entry.lock() {
                    entry.fresh_until = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_credential_rotation_changes_only_the_project_metadata_generation() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let source = root.join("source-role");
        let dest = root.join("dest-role");
        let seal = root.join("mock-seal");
        let put = |path: &std::path::Path, content: &str| {
            crate::project::files::write_private_atomic(path, content.as_bytes()).unwrap();
        };
        put(&source, "fixture-source-role-original");
        put(&dest, "fixture-destination-role");
        put(&seal, "fixture-storage-seal");
        let mut config: Config = serde_json::from_value(serde_json::json!({
            "listen":"127.0.0.1:8765","resource":"https://fixture.example/mcp","storage":root,"clients":[],
            "github": {"repository_token_file":dest, "source_metadata_token_file":source, "storage_key_file":seal}
        }))
        .unwrap();
        let client: Client = serde_json::from_value(serde_json::json!({
            "client_id":"fixture-app","subject":"fixture","expires_at":7,"github_owner_id":42,
            "project_source_repository":"fixture/Atlas"
        }))
        .unwrap();
        let project = Candidate {
            id: 80,
            owner: 42,
            alias: "Atlas".into(),
            repository: "fixture/Atlas-memory".into(),
            source: Some(12),
            automatic: true,
        };
        let owner = Candidate {
            id: 99,
            owner: 42,
            alias: "Owner".into(),
            repository: "fixture/Owner-vault".into(),
            source: None,
            automatic: false,
        };
        let (p, u) =
            (Key::new(&config, &client, false, &project).unwrap(), Key::new(&config, &client, true, &owner).unwrap());
        put(&source, "fixture-source-role-rotated");
        let rotated = Key::new(&config, &client, false, &project).unwrap();
        assert_ne!(rotated, p);
        assert_eq!(Key::new(&config, &client, true, &owner).unwrap(), u);
        config.project_installation_generation = "changed approved destinations".into();
        assert_ne!(Key::new(&config, &client, false, &project).unwrap(), rotated);
        assert_eq!(Key::new(&config, &client, true, &owner).unwrap(), u);
    }
    use std::cell::Cell;
    fn key(id: u64, user: bool) -> Key {
        Key {
            id,
            owner: 7,
            source: (!user).then_some(30),
            repository: format!("example/scope-{id}"),
            source_name: None,
            user,
            credential_generation: None,
        }
    }
    fn probe() -> Probe {
        Probe {
            provider_tip: Some("current".into()),
            etag: Some("\"fixture\"".into()),
            brief: Summary { revision: 4, ..Summary::default() },
        }
    }
    #[test]
    fn two_idle_devices_coalesce_each_scope_and_an_unchanged_ref_reuses_the_snapshot() {
        let cache = Idle::default();
        let start = Instant::now();
        let probes = Cell::new(0);
        let indexes = Cell::new(0);
        for offset in 0..=120 {
            if offset % 8 != 0 {
                continue;
            }
            for _device in 0..2 {
                for (id, user) in [(4, false), (5, true)] {
                    let snapshot = cache
                        .inspect_at(key(id, user), start + Duration::from_secs(offset), |previous| {
                            probes.set(probes.get() + 1);
                            if let Some(previous) = previous {
                                assert_eq!(previous.provider_tip.as_deref(), Some("current"));
                                return Ok(previous.clone());
                            }
                            indexes.set(indexes.get() + 1);
                            Ok(probe())
                        })
                        .unwrap();
                    assert_eq!(snapshot.revision, 4);
                }
            }
        }
        assert_eq!(probes.get(), 16);
        assert_eq!(indexes.get(), 2);
        cache.invalidate(5);
        let refreshed = cache
            .inspect_at(key(5, true), start + Duration::from_secs(121), |_| {
                let mut updated = probe();
                updated.provider_tip = Some("next".into());
                updated.brief.revision = 5;
                Ok(updated)
            })
            .unwrap();
        assert_eq!(refreshed.revision, 5);
        assert_eq!(
            cache
                .inspect_at(key(4, false), start + Duration::from_secs(121), |_| panic!("other scope remains cached"))
                .unwrap()
                .revision,
            4
        );
    }

    #[test]
    fn provider_rate_reset_does_not_replay_a_stale_success() {
        let cache = Idle::default();
        let start = Instant::now();
        cache.inspect_at(key(4, false), start, |_| Ok(probe())).unwrap();
        let errored = cache.inspect_at(key(4, false), start + Duration::from_secs(16), |_| {
            Err(ProviderBackoff(Duration::from_secs(79)).into())
        });
        assert!(errored.is_err());
        let waiting = cache
            .inspect_at(key(4, false), start + Duration::from_secs(52), |_| {
                panic!("must wait on declared provider retry")
            })
            .unwrap_err();
        assert!(retry_delay(&waiting).unwrap() >= Duration::from_secs(43));
        assert_eq!(
            cache
                .inspect_at(key(4, false), start + Duration::from_secs(96), |previous| {
                    assert!(previous.is_none());
                    Ok(probe())
                })
                .unwrap()
                .revision,
            4
        );
    }
}
