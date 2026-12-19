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
use std::collections::{BTreeMap, BTreeSet};

const DATA: &str = "paragma/v1";
const INDEX: &str = "paragma/v1/index.json";
const MARKER: &str = "paragma/v1/binding.json";
const BRANCH: &str = "heads/paragma-memory-v1";
const API: &str = "https://api.github.com";
const INSTALLATION_REPOSITORIES: &str = "/installation/repositories?per_page=100";
const MAX_INSTALLATION_REPOSITORIES: usize = 100;

#[derive(Deserialize)]
struct InstallationRepositories {
    total_count: usize,
    repositories: Vec<Repository>,
}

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
    file_view: Option<super::file_exchange::View>,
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
            file_view: None,
            repository: destination.repository.clone(),
            scope,
            destination_token: credentials.destination,
            sealer,
            marker: marker.clone(),
            #[cfg(test)]
            fake: None,
        };
        let repo = api.verify_repositories(
            &config.clients,
            client,
            destination,
            owner_scope,
            credentials.source_metadata.as_deref(),
        )?;
        Ok((api, repo, marker))
    }

    fn verify_repositories(
        &self,
        configured_clients: &[Client],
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
            binding::verify_project_identity(
                destination,
                &facts,
                source,
                &repo,
                self.marker.source.context("missing project ID")?,
                self.marker.destination,
            )?;
            self.verify_project_installation(configured_clients, destination)?;
        }
        Ok(repo)
    }

    // Installation credentials are independent of user permissions. The
    // same bearer must prove its private scope on GitHub's installation
    // endpoint, regardless of repository metadata. GitHub authorizes the
    // actual tree, commit and ref operations, not these read-only checks.
    fn verify_project_installation(&self, configured_clients: &[Client], destination: &Candidate) -> Result<()> {
        let list: InstallationRepositories = serde_json::from_value(self.facts(INSTALLATION_REPOSITORIES)?)
            .map_err(|_| anyhow::anyhow!("invalid GitHub installation repository proof"))?;
        ensure!(
            (1..=MAX_INSTALLATION_REPOSITORIES).contains(&list.total_count)
                && list.total_count == list.repositories.len(),
            "GitHub installation repository proof is incomplete"
        );
        let sources: BTreeSet<_> = configured_clients.iter().filter_map(|c| c.project_source_id).collect();
        let source_names: BTreeSet<_> = configured_clients
            .iter()
            .filter_map(|c| c.project_source_repository.as_deref().map(str::to_ascii_lowercase))
            .collect();
        let allowed: BTreeMap<_, _> = configured_clients
            .iter()
            .flat_map(|c| c.project.iter().chain(c.user.iter()))
            .flat_map(|b| b.candidates.iter().map(|r| (r.id, r)))
            .collect();
        let mut ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        for repo in list.repositories {
            let name = repo.full_name.to_ascii_lowercase();
            ensure!(
                repo.private
                    && repo.visibility == "private"
                    && !repo.fork
                    && !sources.contains(&repo.id)
                    && !source_names.contains(&name)
                    && allowed.get(&repo.id).is_some_and(|c| {
                        repo.owner.id == c.owner && repo.full_name.eq_ignore_ascii_case(&c.repository)
                    })
                    && ids.insert(repo.id)
                    && names.insert(name),
                "GitHub installation token is not limited to approved private memory destinations"
            );
        }
        ensure!(ids.contains(&destination.id), "GitHub installation did not verify the approved destination");
        Ok(())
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
        ensure!(bytes.len() as u64 == length, "provider file is incomplete");
        bounded_provider_file(bytes.len())?;
        let bytes = if path == MARKER { bytes } else { self.sealer.unseal(path, &bytes)? };
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    fn check(&self, scope: &Scope) -> Result<()> {
        ensure!(&self.scope == scope, "invalid provider scope");
        Ok(())
    }

    /// File views have independent indexes, heads and idempotency receipts.
    /// Older clients reading the note index never load or preview a file.
    pub(super) fn files_for(mut self, view: super::file_exchange::View) -> Self {
        self.file_view = Some(view);
        self
    }

    fn index_path(&self) -> String {
        self.file_view.map_or_else(|| INDEX.to_string(), |v| format!("{}/index.json", v.root()))
    }

    fn index(&self, tip: &str) -> Result<Index> {
        let index: Index = match self.get_file(&self.index_path(), tip)? {
            Some(index) => index,
            None if self.file_view.is_some() => {
                // Still require the existing, explicitly initialized note store.
                let _: Index = self.get_file(INDEX, tip)?.context("the initialized memory index is missing")?;
                Index::default()
            }
            None => anyhow::bail!("the explicitly initialized encrypted index is missing"),
        };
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
        // Recheck identity and credential evidence before reusing any
        // immutable content revision. This is not a write probe.
        // Conditional ref reads do not fetch marker or index bytes again.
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
                bounded_provider_file(protected.len())?;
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

fn bounded_provider_file(bytes: usize) -> Result<()> {
    // The same bounded Contents reader must be able to load every
    // published encrypted object, including the complete scoped index.
    ensure!(bytes <= 1_000_000, "scoped GitHub memory object is too large");
    Ok(())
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
        let root = self.file_view.map_or(DATA, |v| v.root());
        Ok(format!("{root}/{lane}/{}/{id}.json", &id[..2]))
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

    fn read_many(&self, scope: &Scope, keys: &[String]) -> Result<Vec<Option<Record>>> {
        self.check(scope)?;
        ensure!(
            keys.len() <= super::file_exchange::ORIGINAL_LIMIT.div_ceil(super::file_exchange::CHUNK_SIZE),
            "too many file parts"
        );
        let tip = self.tip()?;
        let index = self.index(&tip)?;
        keys.iter()
            .map(|k| {
                let key = path_key(k)?;
                index.records.get(&key).map(|m| self.record(&tip, &key, m)).transpose()
            })
            .collect()
    }

    fn work_snapshot(&self, scope: &Scope) -> Result<(super::store::Summary, Option<Record>)> {
        self.check(scope)?;
        ensure!(matches!(scope, Scope::Project(_)), "invalid work scope");
        let tip = self.tip()?;
        let index = self.index(&tip)?;
        let key = path_key(super::policy::BRIEF)?;
        let brief = index.records.get(&key).map(|m| self.record(&tip, &key, m)).transpose()?;
        Ok((index.summary()?, brief))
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
                    (self.index_path(), encoded),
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

    fn fixture_project_client() -> Client {
        serde_json::from_value(json!({
            "client_id":"fixture","subject":"fixture-owner","expires_at":4102444800i64,"github_owner_id":7,
            "project_source_id":41,"project_source_repository":"example/Atlas",
            "project":{"read":true,"write":true,"replicate":false,"candidates":[
                {"id":42,"alias":"Warehouse","repository":"example/Atlas-memory","owner":7,"source":41,"automatic":true}
            ]}
        }))
        .unwrap()
    }

    fn install_list(repositories: Vec<Value>) -> Value {
        json!({"total_count": repositories.len(), "repositories": repositories})
    }

    #[test]
    fn installation_proof_is_complete_and_limited_to_approved_private_memory_destinations() {
        let mut client = fixture_project_client();
        let mut other = fixture_project_client();
        other.project_source_id = Some(44);
        other.project_source_repository = Some("example/Second".into());
        other.project = None;
        let dest = client.project.as_ref().unwrap().candidates[0].clone();
        let normal = repository(42, "example/Atlas-memory", false);
        let extra = repository(43, "example/Second-memory", false);
        let source_alias = repository(45, "EXAMPLE/SECOND", false);
        let source_id = repository(44, "example/Source-transferred", false);
        for (id, name) in [(43, "example/Second-memory"), (45, "example/second"), (44, "example/Source-transferred")] {
            client.project.as_mut().unwrap().candidates.push(Candidate { id, repository: name.into(), ..dest.clone() });
        }
        let clients = [client, other];
        let mut public = normal.clone();
        public["private"] = json!(false);
        public["visibility"] = json!("public");
        let unknown = repository(99, "example/Other", false);
        let observations = [
            ((200, install_list(vec![normal.clone()])), true),
            ((200, install_list(vec![normal.clone(), extra.clone()])), true),
            ((403, Value::Null), false),
            ((200, json!({"total_count": 1})), false),
            ((200, json!({"total_count": 2, "repositories": [normal.clone()]})), false),
            ((200, install_list(vec![extra])), false),
            ((200, install_list(vec![public])), false),
            ((200, install_list(vec![normal.clone(), normal.clone()])), false),
            ((200, install_list(vec![normal.clone(), unknown])), false),
            ((200, install_list(vec![normal.clone(), source_alias])), false),
            ((200, install_list(vec![normal, source_id])), false),
        ];
        for ((status, response), accepted) in observations {
            let api = GitHub {
                file_view: None,
                fake: Some(Box::new(move |method, path, bearer, body| {
                    assert_eq!((method, path, bearer), ("GET", INSTALLATION_REPOSITORIES, WRITE_DESTINATION));
                    assert!(body.is_none());
                    Ok((status, response.clone()))
                })),
                scope: Scope::Project(42),
                repository: dest.repository.clone(),
                destination_token: WRITE_DESTINATION.into(),
                sealer: super::super::sealed::Sealer::from_key(&[5; 32], 7, 42, false).unwrap(),
                marker: Marker { format: 1, source: Some(41), owner: 7, destination: 42 },
            };
            assert_eq!(api.verify_project_installation(&clients, &dest).is_ok(), accepted);
        }
    }

    struct Fixture {
        tip: String,
        files: BTreeMap<String, String>,
        staged: BTreeMap<String, String>,
        lose_ack: bool,
        allow_write: bool,
        reported_push: Option<bool>,
        metadata_gets: usize,
        installation_gets: usize,
        reference_gets: usize,
        contents_gets: usize,
        installation_available: bool,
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
            allow_write: false,
            reported_push: Some(false),
            metadata_gets: 0,
            installation_gets: 0,
            reference_gets: 0,
            contents_gets: 0,
            installation_available: true,
            commits: 0,
        }));
        let access = state.clone();
        let fake =
            Box::new(move |method: &str, path: &str, credential: &str, body: Option<&Value>| {
                if path == "/repos/example/Atlas" {
                    assert_eq!(method, "GET");
                    assert_eq!(credential, READ_SOURCE);
                    assert!(body.is_none());
                    access.borrow_mut().metadata_gets += 1;
                    return Ok((200, repository(41, "example/Atlas", false)));
                }
                assert_eq!(credential, WRITE_DESTINATION);
                if path == INSTALLATION_REPOSITORIES {
                    assert_eq!(method, "GET");
                    assert!(body.is_none());
                    let mut state = access.borrow_mut();
                    state.installation_gets += 1;
                    return Ok(if state.installation_available {
                        (200, install_list(vec![repository(42, "example/Atlas-memory", false)]))
                    } else {
                        (403, Value::Null)
                    });
                }
                let path = path.strip_prefix("/repos/example/Atlas-memory").unwrap();
                if path.is_empty() {
                    assert_eq!(method, "GET");
                    assert!(body.is_none());
                    let mut fixture = access.borrow_mut();
                    fixture.metadata_gets += 1;
                    let mut response = repository(42, "example/Atlas-memory", fixture.reported_push == Some(true));
                    if fixture.reported_push.is_none() {
                        response.as_object_mut().unwrap().remove("permissions");
                    }
                    return Ok((200, response));
                }
                let mut state = access.borrow_mut();
                if let Some(object) = path.strip_prefix("/contents/") {
                    state.contents_gets += 1;
                    assert_eq!(method, "GET");
                    let (file, tip) = object.split_once("?ref=").unwrap();
                    assert_eq!(tip, state.tip);
                    return Ok(state.files.get(file).map_or((404,Value::Null),|value|{
                    (200,json!({"type":"file","encoding":"base64","size":value.len(),"content":STANDARD.encode(value)}))
                }));
                }
                let body = body.cloned().unwrap_or(Value::Null);
                Ok(match (method, path) {
                    ("GET", "/git/ref/heads/paragma-memory-v1") => {
                        state.reference_gets += 1;
                        (200, json!({"object":{"sha":state.tip}}))
                    }
                    ("GET", path) if path == format!("/git/commits/{}", state.tip) => {
                        (200, json!({"tree":{"sha": if state.tip == TIP { TREE } else { NEXT_TREE }}}))
                    }
                    ("POST", "/git/trees") => {
                        if !state.allow_write {
                            return Ok((403, Value::Null));
                        }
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
            file_view: None,
            fake: Some(fake),
            scope: scope.clone(),
            repository: "example/Atlas-memory".into(),
            destination_token: WRITE_DESTINATION.into(),
            sealer: sealed,
            marker,
        };
        let configured = [fixture_project_client()];
        let client = &configured[0];
        let approved = &client.project.as_ref().unwrap().candidates[0];
        app.verify_repositories(&configured, client, approved, false, Some(READ_SOURCE)).unwrap();
        assert_eq!((state.borrow().metadata_gets, state.borrow().installation_gets), (2, 1));
        assert_eq!(state.borrow().commits, 0);
        state.borrow_mut().reported_push = Some(true);
        state.borrow_mut().installation_available = false;
        assert!(app.verify_repositories(&configured, client, approved, false, Some(READ_SOURCE)).is_err());
        assert_eq!((state.borrow().metadata_gets, state.borrow().installation_gets), (4, 2));
        state.borrow_mut().installation_available = true;
        app.verify_repositories(&configured, client, approved, false, Some(READ_SOURCE)).unwrap();
        assert_eq!((state.borrow().metadata_gets, state.borrow().installation_gets), (6, 3));
        state.borrow_mut().reported_push = None;
        app.verify_repositories(&configured, client, approved, false, Some(READ_SOURCE)).unwrap();
        assert_eq!((state.borrow().metadata_gets, state.borrow().installation_gets), (8, 4));
        assert_eq!(state.borrow().commits, 0);
        let write = Mutation {
            operation: "fixture-test-note-001".into(),
            path: "Notes/Quay.md".into(),
            expected_revision: 0,
            markdown: "Keep the marked quay clear.".into(),
        };
        assert!(app.put(&scope, &write).unwrap_err().to_string().contains("could not stage the scoped update"));
        assert_eq!(app.head(&scope).unwrap(), 0);
        assert!(app.read(&scope, &write.path).unwrap().is_none());
        assert_eq!(state.borrow().commits, 0);
        state.borrow_mut().allow_write = true;
        assert!(app.put(&scope, &write).is_err());
        assert!(matches!(app.put(&scope, &write).unwrap(), Put::Written { revision: 1, .. }));
        assert_eq!(state.borrow().commits, 1);
        assert_eq!(app.read(&scope, &write.path).unwrap().unwrap().markdown, write.markdown);
        let before = {
            let s = state.borrow();
            (s.reference_gets, s.contents_gets)
        };
        let (summary, brief) = app.work_snapshot(&scope).unwrap();
        assert_eq!(summary.revision, 1);
        assert!(brief.is_none());
        let after = state.borrow();
        assert_eq!((after.reference_gets - before.0, after.contents_gets - before.1), (1, 2));
        drop(after);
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
        // File indexes, receipts and records are isolated from the ordinary
        // note branch view even when the same logical key/operation is used.
        for v in [
            super::super::file_exchange::View::Metadata,
            super::super::file_exchange::View::Extraction,
            super::super::file_exchange::View::Original,
        ] {
            app.file_view = Some(v);
            assert_eq!(app.head(&scope).unwrap(), 0);
            assert!(app.read(&scope, &write.path).unwrap().is_none());
            let file = Mutation {
                markdown: format!("synthetic {} representation", v.name()),
                operation: write.operation.clone(),
                path: write.path.clone(),
                expected_revision: 0,
            };
            assert!(matches!(app.put(&scope, &file).unwrap(), Put::Written { revision: 1, .. }));
            assert!(matches!(app.put(&scope, &file).unwrap(), Put::Written { revision: 1, .. }));
            let group = app.read_many(&scope, std::slice::from_ref(&file.path)).unwrap();
            assert_eq!(group[0].as_ref().unwrap().markdown, file.markdown);
        }
        app.file_view = None;
        assert_eq!(app.head(&scope).unwrap(), 2);
        assert_eq!(app.read(&scope, &write.path).unwrap().unwrap().markdown, corrected.markdown);
    }
}
