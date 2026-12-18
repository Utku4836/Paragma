//! GitHub-backed provider for a separately approved private memory repository.
//! A write creates one commit containing the note, index and operation receipt.
//! The branch moves only by a fast-forward from the exact revision we read.
use super::{
    auth::{Client, Config, validate_backing},
    binding::{self, Candidate, Repository},
    store::{Mutation, Page, Provider, Put, Record, Scope, path_key},
    transport::curl_json,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const DATA: &str = "paragma/v1";
const INDEX: &str = "paragma/v1/index.json";
const MARKER: &str = "paragma/v1/binding.json";
const BRANCH: &str = "heads/paragma-memory-v1";
const API: &str = "https://api.github.com";

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Marker {
    format: u8,
    owner: u64,
    source: Option<u64>,
    destination: u64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Index {
    head: i64,
    last_synced_at: Option<i64>,
    records: BTreeMap<String, Meta>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Meta {
    path: String,
    revision: i64,
    digest: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    request_digest: String,
    revision: i64,
    digest: String,
}

#[cfg(test)]
type FakeTransport = Box<dyn Fn(&str, &str, &str, Option<&Value>) -> Result<(u16, Value)>>;

pub struct GitHub {
    #[cfg(test)]
    fake: Option<FakeTransport>,
    scope: Scope,
    repository: String,
    destination_token: String,
    sealer: super::sealed::Sealer,
    marker: Marker,
}

impl GitHub {
    pub fn connect(config: &Config, client: &Client, destination: &Candidate, owner_scope: bool) -> Result<Self> {
        let (api, _, _) = Self::verified(config, client, destination, owner_scope)?;
        Ok(api)
    }

    pub fn initialize(config: &Config, client: &Client, destination: &Candidate, owner_scope: bool) -> Result<()> {
        let (api, repo, marker) = Self::verified(config, client, destination, owner_scope)?;
        if let Some(tip) = api.reference(BRANCH)? {
            api.check_marker(&tip, &marker)?;
            api.index(&tip)?;
            return Ok(());
        }
        let default = repo
            .default_branch
            .context("initialize the private repository with a normal first commit before enrolling it")?;
        ensure!(safe_ref(&default) && format!("heads/{default}") != BRANCH, "invalid or ambiguous default branch");
        let base = api
            .reference(&format!("heads/{default}"))?
            .context("initialize the private repository with a normal first commit before enrolling it")?;
        let index = api.sealer.seal(INDEX, &serde_json::to_vec(&Index::default())?)?;
        let body = json!({"tree":[{"path":MARKER,"type":"blob","mode":"100644","content":serde_json::to_string(&marker)?},
            {"path":INDEX,"type":"blob","mode":"100644","content":index}]});
        let (response, tree) = api.send("POST", "/git/trees", &body)?;
        ensure!(response == 201, "GitHub could not stage an independent memory tree");
        let (response, commit) = api.send(
            "POST",
            "/git/commits",
            &json!({"message":"Initialize scoped Paragma memory", "tree":commit_id(&tree["sha"])?,"parents":[base]}),
        )?;
        ensure!(response == 201, "GitHub could not initialize scoped memory");
        let commit = commit_id(&commit["sha"])?;
        let (response, object) =
            api.send("POST", "/git/refs", &json!({"ref":format!("refs/{BRANCH}"),"sha":commit}))?;
        ensure!(
            response == 201 && commit_id(&object["object"]["sha"])? == commit,
            "memory branch creation not acknowledged; no existing branch was replaced"
        );
        let tip = api.tip()?;
        ensure!(tip == commit, "memory branch changed during initialization");
        api.check_marker(&tip, &marker)?;
        api.index(&tip)?;
        Ok(())
    }

    fn verified(
        config: &Config,
        client: &Client,
        destination: &Candidate,
        owner_scope: bool,
    ) -> Result<(Self, Repository, Marker)> {
        let git = config.github.as_ref().context("GitHub is not configured")?;
        let credentials = git.credentials(!owner_scope)?;
        let sealer =
            super::sealed::Sealer::open_key(&git.storage_key_file, destination.owner, destination.id, owner_scope)?;
        let scope = if owner_scope { Scope::User(client.github_owner_id) } else { Scope::Project(destination.id) };
        let marker =
            Marker { format: 1, owner: destination.owner, source: destination.source, destination: destination.id };
        let api = Self {
            repository: destination.repository.clone(),
            scope,
            destination_token: credentials.destination,
            sealer,
            marker: marker.clone(),
            #[cfg(test)]
            fake: None,
        };
        let repo = api.verify_repositories(client, destination, owner_scope, credentials.source_metadata.as_deref())?;
        Ok((api, repo, marker))
    }

    fn verify_repositories(
        &self,
        client: &Client,
        destination: &Candidate,
        owner_scope: bool,
        source_metadata_token: Option<&str>,
    ) -> Result<Repository> {
        let fact: Repository = serde_json::from_value(self.facts(&format!("/repos/{}", self.repository))?)?;
        let repo = validate_backing(destination, fact)?;
        ensure!(
            repo.private && repo.visibility == "private" && repo.owner.id == destination.owner && !repo.fork,
            "memory repository identity, privacy or ownership could not be verified"
        );
        if owner_scope {
            let members =
                self.facts(&format!("/repos/{}/collaborators?affiliation=all&per_page=2", self.repository))?;
            let ids = members
                .as_array()
                .context("unknown collaborator scope")?
                .iter()
                .map(|member| member["id"].as_u64().context("unverified collaborator"))
                .collect::<Result<Vec<_>>>()?;
            binding::verify_user(destination, &repo, &ids)?;
        } else {
            let source = client.project_source_repository.as_deref().context("verified source is required")?;
            let metadata = source_metadata_token.context("Project source metadata credential is missing")?;
            let facts: Repository = self.source_facts(source, metadata)?;
            binding::verify_project(
                destination,
                &facts,
                source,
                &repo,
                self.marker.source.context("missing project ID")?,
                self.marker.destination,
            )?;
        }
        Ok(repo)
    }

    // The metadata role never reaches any generic provider read/write.
    fn source_facts(&self, source: &str, credential: &str) -> Result<Repository> {
        ensure!(binding::repo_label(source), "a verified source repository label is required");
        let (code, reply) = self.request_as("GET", &format!("/repos/{source}"), credential, None)?;
        ensure!(code == 200, "GitHub could not verify the approved source repository");
        Ok(serde_json::from_value(reply)?)
    }

    fn check_marker(&self, tip: &str, expected: &Marker) -> Result<()> {
        let current: Marker =
            self.get_file(MARKER, tip)?.context("the memory repository has not been explicitly initialized")?;
        ensure!(current == *expected, "memory binding marker disagrees with the verified repository");
        Ok(())
    }

    fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Value)> {
        self.request_as(method, path, &self.destination_token, body)
    }

    fn request_as(&self, method: &str, path: &str, credential: &str, body: Option<&Value>) -> Result<(u16, Value)> {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return fake(method, path, credential, body);
        }
        let encoded = body.map(Value::to_string);
        curl_json(
            method,
            &format!("{API}{path}"),
            Some(credential),
            encoded.as_deref().map(|s| ("application/json", s)),
        )
    }

    fn facts(&self, path: &str) -> Result<Value> {
        let (code, reply) = self.request("GET", path, None)?;
        ensure!(code == 200, "GitHub could not verify this repository or object");
        Ok(reply)
    }

    fn send(&self, method: &str, path: &str, body: &Value) -> Result<(u16, Value)> {
        self.request(method, &format!("/repos/{}{path}", self.repository), Some(body))
    }

    fn reference(&self, branch: &str) -> Result<Option<String>> {
        let (code, value) = self.request("GET", &format!("/repos/{}/git/ref/{branch}", self.repository), None)?;
        match code {
            200 => Ok(Some(commit_id(&value["object"]["sha"])?)),
            404 => Ok(None),
            _ => bail!("GitHub did not return the approved reference"),
        }
    }

    fn tip(&self) -> Result<String> {
        let tip = self.reference(BRANCH)?.context("approved memory branch not found")?;
        self.check_marker(&tip, &self.marker)?;
        Ok(tip)
    }

    fn get_file<T: serde::de::DeserializeOwned>(&self, path: &str, reference: &str) -> Result<Option<T>> {
        let (code, value) =
            self.request("GET", &format!("/repos/{}/contents/{path}?ref={reference}", self.repository), None)?;
        if code == 404 {
            return Ok(None);
        }
        ensure!(
            code == 200 && value["encoding"] == "base64" && value["type"] == "file",
            "GitHub did not return a complete scoped file"
        );
        let data: String = value["content"].as_str().context("missing file body")?.lines().collect();
        let bytes = STANDARD.decode(data)?;
        let length = value["size"].as_u64().context("missing file size")?;
        ensure!(bytes.len() as u64 == length && length <= 1_000_000, "provider file is incomplete or too large");
        let bytes = if path == MARKER { bytes } else { self.sealer.unseal(path, &bytes)? };
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    fn check(&self, scope: &Scope) -> Result<()> {
        ensure!(&self.scope == scope, "invalid provider scope");
        Ok(())
    }

    fn index(&self, tip: &str) -> Result<Index> {
        let index: Index =
            self.get_file(INDEX, tip)?.context("the explicitly initialized encrypted index is missing")?;
        ensure!(
            index.records.len() <= 8_000 && index.records.values().all(|m| (1..=index.head).contains(&m.revision)),
            "invalid index revision or size"
        );
        Ok(index)
    }

    fn record(&self, tip: &str, key: &str, expected: &Meta) -> Result<Record> {
        let file = self.file_for("notes", key)?;
        let record: Record = self.get_file(&file, tip)?.context("provider note is missing")?;
        ensure!(
            record.path == expected.path
                && path_key(&record.path)? == key
                && record.revision == expected.revision
                && record.digest == expected.digest,
            "index and note do not agree"
        );
        record.verify()?;
        Ok(record)
    }

    pub fn probe(
        config: &Config,
        client: &Client,
        destination: &Candidate,
        user: bool,
        prior: Option<&super::idle::Probe>,
    ) -> Result<super::idle::Probe> {
        // Recheck repository identity and allowed provider permissions before
        // reusing any immutable content revision. Conditional ref reads do
        // not fetch marker or index bytes again for a matching commit.
        let (api, _, _) = Self::verified(config, client, destination, user)?;
        let cached_etag = prior.and_then(|v| v.etag.as_deref());
        let reply = super::transport::details(
            "GET",
            &format!("{API}/repos/{}/git/ref/{BRANCH}", api.repository),
            Some(&api.destination_token),
            None,
            cached_etag,
        )?;
        let tip = match reply.status {
            304 => return prior.cloned().context("provider returned a conditional result without a matching revision"),
            200 => commit_id(&reply.data["object"]["sha"])?,
            _ => bail!("provider did not authorize the memory reference"),
        };
        if let Some(previous) = prior.filter(|p| p.provider_tip.as_deref() == Some(tip.as_str())) {
            return Ok(super::idle::Probe { etag: reply.etag, ..previous.clone() });
        }
        api.check_marker(&tip, &api.marker)?;
        let brief = api.index(&tip)?.summary()?;
        Ok(super::idle::Probe { provider_tip: Some(tip), etag: reply.etag, brief })
    }

    fn atomically_commit(&self, tip: &str, files: &[(String, String)]) -> Result<bool> {
        let base = self.facts(&format!("/repos/{}/git/commits/{tip}", self.repository))?;
        let base_tree = commit_id(&base["tree"]["sha"])?;
        let entries = files
            .iter()
            .map(|(path, content)| {
                let protected = self.sealer.seal(path, content.as_bytes())?;
                Ok(json!({"path":path,"content":protected,"type":"blob","mode":"100644"}))
            })
            .collect::<Result<Vec<_>>>()?;
        let (response, tree) = self.send("POST", "/git/trees", &json!({"base_tree":base_tree,"tree":entries}))?;
        ensure!(response == 201, "GitHub could not stage the scoped update");
        let (response, commit) = self.send(
            "POST",
            "/git/commits",
            &json!({
                "message":"Update scoped Paragma memory", "tree":commit_id(&tree["sha"])?, "parents":[tip],
            }),
        )?;
        ensure!(response == 201, "GitHub could not record the scoped update");
        let commit = commit_id(&commit["sha"])?;
        let (response, updated) =
            self.send("PATCH", &format!("/git/refs/{BRANCH}"), &json!({"sha":commit,"force":false}))?;
        match response {
            200 => {
                ensure!(commit_id(&updated["object"]["sha"])? == commit, "provider acknowledgement disagrees");
                Ok(true)
            }
            409 | 422 => Ok(false),
            _ => bail!("GitHub did not acknowledge the scoped update"),
        }
    }
}

fn safe_ref(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name.split('/').all(|p| {
            !p.is_empty()
                && !p.starts_with('.')
                && !p.ends_with('.')
                && !p.ends_with(".lock")
                && !p.contains("..")
                && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
}

fn commit_id(value: &Value) -> Result<String> {
    let sha = value.as_str().context("missing provider revision")?;
    ensure!(
        sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid provider revision"
    );
    Ok(sha.into())
}

impl GitHub {
    fn file_for(&self, lane: &str, key: &str) -> Result<String> {
        let id = self.sealer.locator(lane, key)?;
        Ok(format!("{DATA}/{lane}/{}/{id}.json", &id[..2]))
    }
}

impl Index {
    fn summary(&self) -> Result<super::store::Summary> {
        let brief = self.records.get(&super::store::path_key(super::policy::BRIEF)?);
        Ok(super::store::Summary {
            revision: self.head,
            last_synced_at: self.last_synced_at,
            brief_revision: brief.map_or(0, |v| v.revision),
            brief_digest: brief.map(|v| v.digest.clone()),
        })
    }
}

impl Provider for GitHub {
    fn summary(&self, scope: &Scope) -> Result<super::store::Summary> {
        self.check(scope)?;
        self.index(&self.tip()?)?.summary()
    }

    fn head(&self, scope: &Scope) -> Result<i64> {
        self.check(scope)?;
        Ok(self.index(&self.tip()?)?.head)
    }

    fn read(&self, scope: &Scope, note: &str) -> Result<Option<Record>> {
        self.check(scope)?;
        let tip = self.tip()?;
        let key = path_key(note)?;
        self.index(&tip)?.records.get(&key).map(|m| self.record(&tip, &key, m)).transpose()
    }

    fn page(&self, scope: &Scope, after: i64, limit: u32) -> Result<Page> {
        self.check(scope)?;
        let tip = self.tip()?;
        let index = self.index(&tip)?;
        ensure!(after >= 0 && after <= index.head, "unknown sync cursor; reconcile before continuing");
        let mut records = index.records.iter().filter(|(_, v)| v.revision > after).collect::<Vec<_>>();
        records.sort_unstable_by_key(|(_, v)| v.revision);
        let limit = limit.clamp(1, 16) as usize;
        let more = records.len() > limit;
        let records =
            records.into_iter().take(limit).map(|(k, m)| self.record(&tip, k, m)).collect::<Result<Vec<_>>>()?;
        Ok(Page { through: records.last().map_or(after, |r| r.revision), more, records })
    }

    fn recent(&self, scope: &Scope, limit: u32) -> Result<Vec<Record>> {
        self.check(scope)?;
        let tip = self.tip()?;
        let index = self.index(&tip)?;
        let mut records = index.records.iter().collect::<Vec<_>>();
        records.sort_unstable_by_key(|(_, v)| std::cmp::Reverse(v.revision));
        records.into_iter().take(limit.clamp(1, 12) as usize).map(|(k, m)| self.record(&tip, k, m)).collect()
    }

    fn put(&mut self, scope: &Scope, mutation: &Mutation) -> Result<Put> {
        self.check(scope)?;
        mutation.validate()?;
        let digest = crate::project::files::digest(mutation.markdown.as_bytes());
        let request_digest = crate::project::files::digest(&serde_json::to_vec(mutation)?);
        let key = path_key(&mutation.path)?;
        let operation = self.file_for("operations", &mutation.operation)?;
        for _ in 0..2 {
            let tip = self.tip()?;
            if let Some(old) = self.get_file::<Receipt>(&operation, &tip)? {
                ensure!(
                    old.request_digest == request_digest && old.digest == digest && old.revision > 0,
                    "operation identifier already belongs to another write"
                );
                return Ok(Put::Written { revision: old.revision, digest });
            }
            let mut index = self.index(&tip)?;
            let current = index.records.get(&key);
            let actual = current.map_or(0, |m| m.revision);
            if actual != mutation.expected_revision {
                return Ok(Put::Conflict { current_revision: actual });
            }
            let revision = index.head.checked_add(1).context("revision exhausted")?;
            let now = crate::output::now();
            let record = Record {
                // Use the established provider display spelling for an
                // edit to the same portable identity and checked revision.
                path: current.map_or_else(|| mutation.path.clone(), |record| record.path.clone()),
                markdown: mutation.markdown.clone(),
                revision,
                digest: digest.clone(),
                updated_at: now,
            };
            record.verify()?;
            index.head = revision;
            index.last_synced_at = Some(now);
            index.records.insert(key.clone(), Meta { path: record.path.clone(), revision, digest: digest.clone() });
            let receipt = Receipt { request_digest: request_digest.clone(), revision, digest: digest.clone() };
            let encoded = serde_json::to_string(&index)?;
            ensure!(
                encoded.len() < 700_000 && index.records.len() <= 8_000,
                "provider index capacity reached; no write applied"
            );
            if self.atomically_commit(
                &tip,
                &[
                    (self.file_for("notes", &key)?, serde_json::to_string(&record)?),
                    (operation.clone(), serde_json::to_string(&receipt)?),
                    (INDEX.into(), encoded),
                ],
            )? {
                return Ok(Put::Written { revision, digest });
            }
        }
        bail!("provider changed during the write; retry the same operation identifier")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};
    const TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const TREE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const NEXT: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const NEXT_TREE: &str = "dddddddddddddddddddddddddddddddddddddddd";
    const READ_SOURCE: &str = "synthetic-read-role";
    const WRITE_DESTINATION: &str = "synthetic-destination-role";

    fn repository(id: u64, name: &str, push: bool) -> Value {
        json!({"id":id,"full_name":name,"private":true,"visibility":"private","fork":false,
               "owner":{"id":7,"type":"User"},"permissions":{"admin":false,"push":push},"default_branch":"main"})
    }

    struct Fixture {
        tip: String,
        files: BTreeMap<String, String>,
        staged: BTreeMap<String, String>,
        lose_ack: bool,
        commits: usize,
    }

    #[test]
    fn github_provider_recovers_unacknowledged_commit_and_does_not_publish_plaintext() {
        let marker = Marker { format: 1, source: Some(41), owner: 7, destination: 42 };
        let sealed = super::super::sealed::Sealer::from_key(&[5; 32], 7, 42, false).unwrap();
        let start = BTreeMap::from([
            (MARKER.into(), serde_json::to_string(&marker).unwrap()),
            (INDEX.into(), sealed.seal(INDEX, &serde_json::to_vec(&Index::default()).unwrap()).unwrap()),
        ]);
        let state = Rc::new(RefCell::new(Fixture {
            tip: TIP.into(),
            files: start,
            staged: BTreeMap::new(),
            lose_ack: true,
            commits: 0,
        }));
        let access = state.clone();
        let fake =
            Box::new(move |method: &str, path: &str, credential: &str, body: Option<&Value>| {
                if path == "/repos/example/Atlas" {
                    assert_eq!(method, "GET");
                    assert_eq!(credential, READ_SOURCE);
                    assert!(body.is_none());
                    return Ok((200, repository(41, "example/Atlas", false)));
                }
                assert_eq!(credential, WRITE_DESTINATION);
                let path = path.strip_prefix("/repos/example/Atlas-memory").unwrap();
                if path.is_empty() {
                    assert_eq!(method, "GET");
                    assert!(body.is_none());
                    return Ok((200, repository(42, "example/Atlas-memory", true)));
                }
                let mut state = access.borrow_mut();
                if let Some(object) = path.strip_prefix("/contents/") {
                    assert_eq!(method, "GET");
                    let (file, tip) = object.split_once("?ref=").unwrap();
                    assert_eq!(tip, state.tip);
                    return Ok(state.files.get(file).map_or((404,Value::Null),|value|{
                    (200,json!({"type":"file","encoding":"base64","size":value.len(),"content":STANDARD.encode(value)}))
                }));
                }
                let body = body.cloned().unwrap_or(Value::Null);
                Ok(match (method, path) {
                    ("GET", "/git/ref/heads/paragma-memory-v1") => (200, json!({"object":{"sha":state.tip}})),
                    ("GET", path) if path == format!("/git/commits/{}", state.tip) => {
                        (200, json!({"tree":{"sha": if state.tip == TIP { TREE } else { NEXT_TREE }}}))
                    }
                    ("POST", "/git/trees") => {
                        assert_eq!(body["base_tree"], if state.tip == TIP { TREE } else { NEXT_TREE });
                        for entry in body["tree"].as_array().unwrap() {
                            let content = entry["content"].as_str().unwrap();
                            assert!(!content.contains("marked quay"));
                            assert!(!content.contains("test-note-001"));
                            state.staged.insert(entry["path"].as_str().unwrap().into(), content.into());
                        }
                        (201, json!({"sha":NEXT_TREE}))
                    }
                    ("POST", "/git/commits") => {
                        assert_eq!(body["parents"], json!([state.tip]));
                        assert_eq!(body["tree"], NEXT_TREE);
                        state.commits += 1;
                        (201, json!({"sha":NEXT}))
                    }
                    ("PATCH", "/git/refs/heads/paragma-memory-v1") => {
                        assert_eq!(body, json!({"sha":NEXT,"force":false}));
                        state.tip = NEXT.into();
                        let staged = std::mem::take(&mut state.staged);
                        state.files.extend(staged);
                        if std::mem::take(&mut state.lose_ack) {
                            bail!("synthetic acknowledgement lost")
                        }
                        (200, json!({"object":{"sha":NEXT}}))
                    }
                    _ => panic!("unexpected fixture operation {method} {path}"),
                })
            });
        let scope = Scope::Project(42);
        let mut app = GitHub {
            fake: Some(fake),
            scope: scope.clone(),
            repository: "example/Atlas-memory".into(),
            destination_token: WRITE_DESTINATION.into(),
            sealer: sealed,
            marker,
        };
        let client: Client = serde_json::from_value(json!({
            "client_id":"fixture","subject":"fixture-owner","expires_at":4102444800i64,"github_owner_id":7,
            "project_source_id":41,"project_source_repository":"example/Atlas"
        }))
        .unwrap();
        let approved = Candidate {
            id: 42,
            alias: "Warehouse".into(),
            repository: "example/Atlas-memory".into(),
            owner: 7,
            source: Some(41),
            automatic: true,
        };
        app.verify_repositories(&client, &approved, false, Some(READ_SOURCE)).unwrap();
        let write = Mutation {
            operation: "fixture-test-note-001".into(),
            path: "Notes/Quay.md".into(),
            expected_revision: 0,
            markdown: "Keep the marked quay clear.".into(),
        };
        assert!(app.put(&scope, &write).is_err());
        assert!(matches!(app.put(&scope, &write).unwrap(), Put::Written { revision: 1, .. }));
        assert_eq!(state.borrow().commits, 1);
        assert_eq!(app.read(&scope, &write.path).unwrap().unwrap().markdown, write.markdown);
        let delta = app.page(&scope, 0, 8).unwrap();
        assert_eq!(delta.through, 1);
        assert!(!delta.more);
        let conflicting = Mutation {
            operation: "fixture-test-note-002".into(),
            path: "notes/quay.md".into(),
            expected_revision: 0,
            markdown: "Keep the north quay clear.".into(),
        };
        assert_eq!(app.put(&scope, &conflicting).unwrap(), Put::Conflict { current_revision: 1 });
        let corrected = Mutation { operation: "fixture-test-note-003".into(), expected_revision: 1, ..conflicting };
        assert!(matches!(app.put(&scope, &corrected).unwrap(), Put::Written { revision: 2, .. }));
        let result = app.read(&scope, &corrected.path).unwrap().unwrap();
        assert_eq!(result.path, write.path);
        assert_eq!(result.markdown, corrected.markdown);
        assert_eq!(state.borrow().commits, 2);
    }
}
