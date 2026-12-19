//! Transport authorization is not GitHub authorization. The MCP bearer is
//! accepted only for this resource and never sent to the storage provider.
use super::binding::{Binding, Candidate, repo_label};
use anyhow::{Context, Result, ensure};
use axum::http::{HeaderMap, Uri, header};
use serde::Deserialize;
use std::{
    fs,
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
};
use subtle::ConstantTimeEq;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub listen: SocketAddr,
    pub resource: String,
    pub setup_url: Option<String>,
    #[serde(default)]
    pub origins: Vec<String>,
    pub storage: PathBuf,
    pub oauth: Option<OAuth>,
    #[serde(default)]
    pub fixture: bool,
    pub clients: Vec<Client>,
    pub github: Option<GitHub>,
    /// Project installation checks use the complete operator allowlist.
    #[serde(skip)]
    pub(super) project_installation_generation: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuth {
    pub issuer: String,
    pub introspection_endpoint: String,
    pub introspection_client: String,
    pub introspection_secret_file: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitHub {
    /// GitHub App installation credential scoped only to approved memory destinations.
    pub repository_token_file: PathBuf,
    /// Separate GitHub App installation credential for Project source metadata only.
    pub source_metadata_token_file: Option<PathBuf>,
    pub storage_key_file: PathBuf,
    pub device_client_id: Option<String>,
}

pub(super) struct RepositoryCredentials {
    pub destination: String,
    pub source_metadata: Option<String>,
}

impl GitHub {
    fn validate_files(&self, has_projects: bool) -> Result<()> {
        ensure!(
            self.repository_token_file.is_absolute() && self.storage_key_file.is_absolute(),
            "hosted mode requires an explicit GitHub App memory credential input"
        );
        if has_projects {
            ensure!(
                self.source_metadata_token_file.is_some(),
                "hosted Project memory requires a separate GitHub source metadata credential"
            );
        }
        if let Some(source) = &self.source_metadata_token_file {
            ensure!(
                source.is_absolute() && source != &self.repository_token_file,
                "source metadata and destination credentials require separate absolute files"
            );
        }
        Ok(())
    }

    pub(super) fn credentials(&self, for_project: bool) -> Result<RepositoryCredentials> {
        self.validate_files(for_project)?;
        let destination = read_credential(&self.repository_token_file)?;
        let source_metadata = if for_project {
            let source =
                self.source_metadata_token_file.as_deref().context("Project source metadata credential is missing")?;
            let metadata = read_credential(source)?;
            ensure!(
                !bool::from(metadata.as_bytes().ct_eq(destination.as_bytes())),
                "source metadata and destination credentials must be different"
            );
            Some(metadata)
        } else {
            None
        };
        Ok(RepositoryCredentials { destination, source_metadata })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub client_id: String,
    pub subject: String,
    pub expires_at: i64,
    pub github_owner_id: u64,
    /// Shared project backing can belong to a different verified GitHub owner.
    pub project_repository_owner_id: Option<u64>,
    /// Hash of a separate scoped replica bearer (also used by fixtures).
    /// Ordinary hosted MCP clients use the external OAuth issuer instead.
    pub device_sha256: Option<String>,
    pub project_source_id: Option<u64>,
    pub project_source_repository: Option<String>,
    pub project: Option<Binding>,
    pub user: Option<Binding>,
    #[serde(default)]
    pub user_context: bool,
}

pub struct Principal<'a> {
    pub client: &'a Client,
    pub device: bool,
}

pub(super) fn absolute_url(value: &str, fixture: bool) -> Result<Uri> {
    let parsed: Uri = value.parse()?;
    let authority = parsed.authority().context("absolute URL is required")?;
    ensure!(!authority.as_str().contains('@') && !value.contains('#'), "invalid service URL");
    ensure!(
        parsed.scheme_str() == Some("https")
            || (fixture && parsed.scheme_str() == Some("http") && matches!(authority.host(), "127.0.0.1" | "[::1]")),
        "an HTTPS service URL is required"
    );
    Ok(parsed)
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = read_private(path, 256 * 1024)?;
        let mut config: Self = serde_json::from_slice(&bytes)?;
        ensure!(config.listen.ip().is_loopback(), "bind behind a TLS reverse proxy on loopback");
        let uri = absolute_url(&config.resource, config.fixture)?;
        ensure!(uri.path() == "/mcp" && uri.query().is_none(), "the resource must be the canonical /mcp URL");
        if let Some(setup) = &config.setup_url {
            absolute_url(setup, config.fixture)?;
        }
        ensure!(config.storage.is_absolute() && config.origins.len() <= 16, "invalid storage or origin configuration");
        for origin in &config.origins {
            let parsed = absolute_url(origin, config.fixture)?;
            ensure!(
                parsed.path() == "/" && parsed.query().is_none() && !origin.ends_with('/'),
                "invalid Origin allowlist entry"
            );
        }
        if config.fixture {
            ensure!(
                uri.scheme_str() == Some("http") && config.oauth.is_none() && config.github.is_none(),
                "fixtures use loopback only and cannot connect to live providers"
            );
        } else {
            let oauth = config.oauth.as_ref().context("hosted mode requires an MCP OAuth issuer")?;
            let issuer = absolute_url(&oauth.issuer, false)?;
            let endpoint = absolute_url(&oauth.introspection_endpoint, false)?;
            ensure!(
                issuer.authority() == endpoint.authority()
                    && issuer.query().is_none()
                    && endpoint.query().is_none()
                    && !oauth.introspection_client.is_empty()
                    && oauth.introspection_secret_file.is_absolute(),
                "invalid issuer or token introspection configuration"
            );
            config
                .github
                .as_ref()
                .context("hosted mode requires an explicit GitHub App memory credential input")?
                .validate_files(config.clients.iter().any(|c| c.project.is_some()))?;
        }
        ensure!(config.clients.len() <= 128, "too many configured clients");
        let mut identities = std::collections::HashSet::new();
        let mut digests = std::collections::HashSet::new();
        let mut project_backings = std::collections::HashSet::new();
        let mut approved_publishers = std::collections::HashSet::new();
        let mut personal_backings = std::collections::HashSet::new();
        let mut backing_identity = std::collections::HashMap::new();
        for c in &config.clients {
            ensure!(
                c.github_owner_id > 0
                    && c.expires_at > 0
                    && (1..=256).contains(&c.client_id.len())
                    && (1..=256).contains(&c.subject.len())
                    && !c.subject.chars().chain(c.client_id.chars()).any(char::is_control)
                    && identities.insert((&c.client_id, &c.subject)),
                "invalid or duplicate client grant"
            );
            if let Some(digest) = &c.device_sha256 {
                ensure!(
                    digest.len() == 64
                        && digest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                        && digests.insert(digest),
                    "invalid or duplicate device credential digest"
                );
            }
            if let Some(project) = &c.project {
                let source =
                    c.project_source_id.filter(|id| *id > 0).context("project grant requires a verified source ID")?;
                ensure!(
                    c.project_source_repository.as_deref().is_some_and(repo_label),
                    "project grant requires a verified source repository"
                );
                project.verify(c.project_repository_owner_id.unwrap_or(c.github_owner_id), Some(source))?;
                project_backings.extend(project.candidates.iter().map(|r| r.id));
                ensure!(
                    !project.files.publish || c.device_sha256.is_some(),
                    "publishing files requires a separate enrolled device credential"
                );
                if project.publish_brief {
                    ensure!(
                        c.device_sha256.is_some(),
                        "the work-brief publisher must have a separate enrolled device credential"
                    );
                    for repo in &project.candidates {
                        ensure!(
                            approved_publishers.insert(repo.id),
                            "a project memory can have only one designated work-brief publisher"
                        );
                    }
                }
            }
            if let Some(user) = &c.user {
                user.verify(c.github_owner_id, None)?;
                personal_backings.extend(user.candidates.iter().map(|r| r.id));
            }
            for binding in c.project.iter().chain(c.user.iter()) {
                for backing in &binding.candidates {
                    let identity = (backing.owner, backing.source, backing.repository.to_ascii_lowercase());
                    if let Some(prior) = backing_identity.insert(backing.id, identity.clone()) {
                        ensure!(
                            prior == identity,
                            "one repository identity cannot be reused across different scopes or labels"
                        );
                    }
                }
            }
        }
        ensure!(project_backings.is_disjoint(&personal_backings), "project and owner storage must be separate");
        if config.github.is_some() {
            config.project_installation_generation = crate::project::files::digest(&bytes);
        }
        Ok(config)
    }

    pub fn allows_origin(&self, headers: &HeaderMap) -> bool {
        let mut values = headers.get_all(header::ORIGIN).iter();
        match (values.next(), values.next()) {
            (None, None) => true,
            (Some(origin), None) => origin.to_str().is_ok_and(|origin| self.origins.iter().any(|o| o == origin)),
            _ => false,
        }
    }

    pub fn oauth_metadata_url(&self) -> Option<String> {
        self.oauth.as_ref()?;
        Some(format!("{}/.well-known/oauth-protected-resource/mcp", self.resource.strip_suffix("/mcp")?))
    }

    pub fn authenticate(&self, headers: &HeaderMap) -> Result<Option<Principal<'_>>> {
        let mut values = headers.get_all(header::AUTHORIZATION).iter();
        let Some(auth) = values.next().and_then(|v| v.to_str().ok()) else { return Ok(None) };
        if values.next().is_some() {
            return Ok(None);
        }
        let Some((scheme, token)) = auth.split_once(' ') else { return Ok(None) };
        if !scheme.eq_ignore_ascii_case("bearer")
            || !(24..=8192).contains(&token.len())
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'='))
        {
            return Ok(None);
        }
        let now = crate::output::now();
        let digest = crate::project::files::digest(token.as_bytes());
        let device = self
            .clients
            .iter()
            .find(|c| c.device_sha256.as_ref().is_some_and(|d| bool::from(d.as_bytes().ct_eq(digest.as_bytes()))));
        if let Some(client) = device {
            return Ok((client.expires_at > now).then_some(Principal { client, device: true }));
        }
        let Some(oauth) = &self.oauth else { return Ok(None) };
        let secret = read_credential(&oauth.introspection_secret_file)?;
        let form = format!(
            "token={}&token_type_hint=access_token&client_id={}&client_secret={}",
            percent(token),
            percent(&oauth.introspection_client),
            percent(&secret)
        );
        let (status, data) = super::transport::curl_json(
            "POST",
            &oauth.introspection_endpoint,
            None,
            Some(("application/x-www-form-urlencoded", &form)),
        )?;
        if status != 200 {
            return Ok(None);
        }
        let probe: Probe = serde_json::from_value(data)?;
        if !probe.active
            || probe.iss.as_deref() != Some(oauth.issuer.as_str())
            || !probe.aud.has(&self.resource)
            || probe.exp.is_none_or(|t| t <= now)
            || probe.nbf.is_some_and(|t| t > now)
            || !probe.scope.as_deref().is_some_and(|scopes| scopes.split_ascii_whitespace().any(|v| v == "memory"))
        {
            return Ok(None);
        }
        Ok(self
            .clients
            .iter()
            .find(|c| {
                c.expires_at > now
                    && probe.sub.as_deref() == Some(c.subject.as_str())
                    && probe.client_id.as_deref() == Some(c.client_id.as_str())
            })
            .map(|client| Principal { client, device: false }))
    }

    pub fn same_service(&self, startup: &Self) -> bool {
        self.listen == startup.listen
            && self.resource == startup.resource
            && self.storage == startup.storage
            && self.fixture == startup.fixture
    }
}

pub fn read_private(path: &Path, max: u64) -> Result<Vec<u8>> {
    ensure!(path.is_absolute(), "private file requires an absolute path");
    let metadata = fs::symlink_metadata(path)?;
    ensure!(private_file(&metadata) && metadata.len() <= max, "invalid private file permissions or size");
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = opts.open(path)?;
    let current = f.metadata()?;
    ensure!(private_file(&current) && current.len() <= max, "private file changed");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!((metadata.dev(), metadata.ino()) == (current.dev(), current.ino()), "private file changed");
    }
    let mut b = Vec::new();
    f.take(max + 1).read_to_end(&mut b)?;
    ensure!(b.len() as u64 <= max, "private file grew past its limit");
    Ok(b)
}

fn private_file(m: &fs::Metadata) -> bool {
    if !m.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        m.mode() & 0o077 == 0 && m.nlink() == 1
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 == 0
    }
    #[cfg(not(any(unix, windows)))]
    true
}

pub fn read_credential(path: &Path) -> Result<String> {
    let raw = String::from_utf8(read_private(path, 16_384)?)?;
    let token = raw.trim();
    ensure!(
        (16..=8192).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\')),
        "invalid credential format"
    );
    Ok(token.into())
}

pub fn validate_backing(
    candidate: &Candidate,
    proof: super::binding::Repository,
) -> Result<super::binding::Repository> {
    ensure!(
        candidate.id == proof.id && candidate.repository.eq_ignore_ascii_case(&proof.full_name),
        "repository identity changed"
    );
    Ok(proof)
}

pub(super) fn percent(text: &str) -> String {
    let mut s = String::new();
    for byte in text.bytes() {
        use std::fmt::Write;
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            s.push(char::from(byte));
        } else {
            let _ = write!(s, "%{byte:02X}");
        }
    }
    s
}

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
    #[default]
    None,
}
impl Audience {
    fn has(&self, resource: &str) -> bool {
        match self {
            Self::One(aud) => aud == resource,
            Self::Many(aud) => aud.iter().any(|v| v == resource),
            Self::None => false,
        }
    }
}

#[derive(Deserialize)]
struct Probe {
    active: bool,
    iss: Option<String>,
    #[serde(default)]
    aud: Audience,
    sub: Option<String>,
    client_id: Option<String>,
    exp: Option<i64>,
    nbf: Option<i64>,
    scope: Option<String>,
}

#[cfg(test)]
mod repository_credential_tests {
    use super::*;

    #[test]
    fn project_needs_two_credentials_but_user_never_reads_the_source_file() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let destination = root.join("memory-role");
        let source = root.join("metadata-role");
        let put = |path: &Path, content: &str| {
            crate::project::files::write_private_atomic(path, content.as_bytes()).unwrap();
        };
        const MEMORY: &str = "fixture-destination-role";
        const METADATA: &str = "fixture-source-metadata-role";
        put(&destination, MEMORY);
        let mut github = GitHub {
            repository_token_file: destination.clone(),
            source_metadata_token_file: None,
            storage_key_file: root.join("storage-seal"),
            device_client_id: None,
        };
        assert!(github.credentials(true).is_err());
        assert!(github.credentials(false).unwrap().source_metadata.is_none());
        github.source_metadata_token_file = Some(destination);
        assert!(github.credentials(true).is_err());
        github.source_metadata_token_file = Some(source.clone());
        assert!(github.credentials(true).is_err());
        assert!(github.credentials(false).unwrap().source_metadata.is_none());

        put(&source, MEMORY);
        assert!(github.credentials(true).is_err());
        put(&source, METADATA);
        let roles = github.credentials(true).unwrap();
        assert!(roles.destination == MEMORY && roles.source_metadata.as_deref() == Some(METADATA));
        assert!(github.credentials(false).unwrap().source_metadata.is_none());
    }
}
