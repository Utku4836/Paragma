//! The opted-in device replica. CLI startup pays only a cheap local marker
//! lookup; network and directory work happen outside ordinary commands.
use super::{
    auth::read_credential,
    policy::{self, Area, Brief, encode_user},
    store::{MAX_NOTE_BYTES, Mutation, Page, Put, Record, path_key},
    transport,
};
use crate::{
    index::Index,
    output::now,
    project::{
        Home, Project,
        files::{self, WriteLock},
        personal::{Personal, ProjectBoundary},
    },
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime},
};

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Explicitly enroll this device for an already approved hosted memory connection.
    Connect {
        /// The HTTPS Paragma service's /mcp resource URL.
        endpoint: String,
        /// A separate issued device credential in an owner-only file, not a GitHub token.
        #[arg(long)]
        device_token_file: PathBuf,
        /// Also connect the project's linked checkout memory.
        #[arg(long)]
        local_project: Option<String>,
        /// Independently connect owner-only User notes.
        #[arg(long)]
        user: bool,
        /// Local synthetic profiles only; the fixture service cannot use live providers.
        #[arg(long, hide = true)]
        fixture: bool,
    },
    /// Explicitly publish just one managed Project file view to its approved destination.
    /// No automatic file scan or upload. A retry is idempotent if the data is unchanged.
    ShareFile {
        /// Stable file:<note>:<id> reference; never a path.
        reference: String,
        #[arg(long, value_enum)]
        representation: super::file_exchange::View,
        /// Page/line/time selection for extraction, not a command.
        #[arg(long)]
        part: Option<String>,
        /// Previously observed revision; zero only creates. Conflicts never overwrite.
        #[arg(long, default_value_t = 0)]
        if_revision: i64,
    },
    /// Catch up now; automatic catch-up does not require this command.
    Now,
    /// Remove only this device's connection, not notes or provider state.
    Disconnect {
        /// Disconnect only the separately enrolled owner User scope.
        #[arg(long, conflicts_with = "local_project")]
        user: bool,
        /// Disconnect only the selected local Project scope.
        #[arg(long)]
        local_project: bool,
    },
    /// An independent worker started by the local change marker.
    #[command(hide = true)]
    Background,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Link {
    endpoint: String,
    token_file: PathBuf,
    project: Option<LinkedProject>,
    user_binding: Option<u64>,
    fixture: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LinkedProject {
    local: String,
    source: String,
    binding: u64,
    destination: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    project: Lane,
    user: Lane,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Lane {
    cursor: i64,
    #[serde(default)]
    last_scan: i64,
    seen: BTreeMap<String, Seen>,
    scanned: BTreeMap<String, Stamp>,
    #[serde(default)]
    portable_keys: bool,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    local_collisions: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pending_paths: BTreeMap<String, PendingPath>,
    #[serde(default)]
    last_recheck: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recheck_after: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct PendingPath {
    path: String,
    revision: i64,
    digest: String,
    // Once the unique survivor has diverged, only an exact match can
    // join the remote edition. Its old baseline cannot authorize a write.
    needs_review: bool,
    // Avoid asking the provider about a known divergent local edition
    // again unless this note, or its provider revision, actually changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checked_local: Option<String>,
}

impl Lane {
    fn use_portable_keys(&mut self) -> Result<()> {
        if !self.portable_keys {
            // The original draft journal keyed Project receipts by display
            // spelling. Keep the newest acknowledgement for each identity;
            // a known conflict still needs a deliberate local resolution.
            let mut portable = BTreeMap::<String, Seen>::new();
            for (display, value) in &self.seen {
                let key = path_key(display)?;
                let mut seen = value.clone();
                if let Some(old) = portable.get_mut(&key) {
                    let conflict = old.conflict || seen.conflict;
                    if old.revision < seen.revision {
                        seen.conflict = conflict;
                        *old = seen;
                    } else {
                        old.conflict = conflict;
                    }
                } else {
                    portable.insert(key, seen);
                }
            }
            self.seen = portable;
            self.scanned.clear();
            self.last_scan = 0;
            self.portable_keys = true;
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Seen {
    revision: i64,
    // Exact provider bytes, independently checked before acknowledging.
    digest: String,
    // Only stored when the committed local representation differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_digest: Option<String>,
    conflict: bool,
}

impl Seen {
    fn local_digest(&self) -> &str {
        self.local_digest.as_deref().unwrap_or(&self.digest)
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Stamp {
    size: u64,
    nanos: u128,
}

#[derive(Default, Deserialize, Serialize)]
struct Status {
    tried: i64,
    successful: Option<i64>,
    received: usize,
    sent: usize,
    conflicts: usize,
    #[serde(default)]
    local_collisions: usize,
    #[serde(default)]
    pending_paths: usize,
    #[serde(default)]
    path_reviews: usize,
    unavailable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<bool>,
    #[serde(default, skip_serializing_if = "Retry::is_clear")]
    project_retry: Retry,
    #[serde(default, skip_serializing_if = "Retry::is_clear")]
    user_retry: Retry,
}

#[derive(Default, Deserialize, Serialize)]
struct Retry {
    until: Option<i64>,
    unavailable: bool,
}

impl Retry {
    fn is_clear(&self) -> bool {
        self.until.is_none()
    }

    fn waiting(&self, manual: bool) -> bool {
        (!self.unavailable || !manual) && self.until.is_some_and(|at| now() < at)
    }
}

const CHECK_AFTER: Duration = Duration::from_secs(8);
const RETRY_AFTER: Duration = Duration::from_secs(18);
const RECONCILE_AFTER: i64 = 45;
const MAX_CATCHUP_PAGES: usize = 24;
const PATHS_PER_RECHECK: usize = 12;

fn root(home: &Home) -> PathBuf {
    crate::sync::dir(home).join("remote")
}
fn link_path(home: &Home) -> PathBuf {
    root(home).join("link.json")
}
fn stamp_path(home: &Home) -> PathBuf {
    root(home).join("tick")
}
fn status_path(home: &Home) -> PathBuf {
    root(home).join("status.json")
}
fn dirty_path(home: &Home) -> PathBuf {
    root(home).join("dirty")
}
fn journal_path(home: &Home) -> PathBuf {
    root(home).join("journal.json")
}

fn load<T: serde::de::DeserializeOwned>(p: &Path, limit: u64) -> Result<Option<T>> {
    match fs::symlink_metadata(p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(_) => Ok(Some(serde_json::from_slice(&super::auth::read_private(p, limit)?)?)),
    }
}
fn save<T: Serialize>(p: &Path, data: &T) -> Result<()> {
    files::write_private_durable(p, &serde_json::to_vec(data)?)
}

pub fn run(home: &Home, cwd: &Path, args: Args) -> Result<()> {
    match args.action {
        None => show(home),
        Some(Action::ShareFile { reference, representation, part, if_revision }) => share_file(
            home,
            cwd,
            super::file_exchange::Selection {
                scope: super::file_exchange::Area::Project,
                reference,
                representation,
                part,
            },
            if_revision,
        ),
        Some(Action::Now) => {
            worker(home, true)?;
            show(home)
        }
        Some(Action::Disconnect { user, local_project }) => {
            let _lock = lock(home, true)?.context("remote sync is still running; try again shortly")?;
            let Some(mut link): Option<Link> = load(&link_path(home), 64 * 1024)? else {
                println!("No remote memory connection on this device.");
                return Ok(());
            };
            let remove_project = !user;
            let remove_user = !local_project;
            if remove_project {
                link.project = None;
            }
            if remove_user {
                link.user_binding = None;
            }
            let connected = link.project.is_some() || link.user_binding.is_some();
            // Revoke the local connection first. An interrupted receipt cleanup
            // must not leave this scope enabled or reset the other scope.
            if connected {
                save(&link_path(home), &link)?;
            } else {
                fs::remove_file(link_path(home))?;
            }
            let mut journal: Journal = load(&journal_path(home), 12 * 1024 * 1024)?.unwrap_or_default();
            if remove_project {
                journal.project = Lane::default();
            }
            if remove_user {
                journal.user = Lane::default();
            }
            save(&journal_path(home), &journal)?;
            let mut status: Status = load(&status_path(home), 64 * 1024)?.unwrap_or_default();
            status.conflicts =
                journal.project.seen.values().chain(journal.user.seen.values()).filter(|v| v.conflict).count();
            status.local_collisions = journal.project.local_collisions.len();
            status.pending_paths = journal.project.pending_paths.values().filter(|p| !p.needs_review).count();
            status.path_reviews = journal.project.pending_paths.values().filter(|p| p.needs_review).count();
            if remove_project {
                status.project_retry = Retry::default();
            }
            if remove_user {
                status.user_retry = Retry::default();
            }
            status.unavailable = status.project_retry.unavailable || status.user_retry.unavailable;
            if !connected {
                status = Status::default();
            }
            save(&status_path(home), &status)?;
            let lane = if user {
                "User"
            } else if local_project {
                "Project"
            } else {
                "Project and User"
            };
            println!("Disconnected {lane} on this device. Local notes and provider copies were kept.");
            Ok(())
        }
        Some(Action::Background) => worker(home, false),
        Some(Action::Connect { endpoint, device_token_file, local_project: project, user, fixture }) => {
            ensure!(project.is_some() || user, "select --local-project, --user, or both");
            ensure!(
                endpoint.ends_with("/mcp") && !endpoint.contains(['#', '?', '@']),
                "use the canonical /mcp resource URL"
            );
            let endpoint = endpoint.strip_suffix("/mcp").context("invalid endpoint")?.to_string();
            super::auth::absolute_url(&endpoint, fixture)?;
            let token_file = std::path::absolute(device_token_file)?;
            let _lock = lock(home, true)?.context("remote sync is still running; try again shortly")?;
            let existing: Option<Link> = load(&link_path(home), 64 * 1024)?;
            let mut link = if let Some(previous) = existing {
                ensure!(
                    previous.endpoint == endpoint && previous.token_file == token_file && previous.fixture == fixture,
                    "disconnect this device explicitly before changing credentials or service"
                );
                previous
            } else {
                Link { endpoint, token_file, project: None, user_binding: None, fixture }
            };
            let adding_project = project.is_some();
            if let Some(local) = project {
                ensure!(link.project.is_none(), "disconnect Project explicitly before changing its destination");
                crate::project::check_name(&local)?;
                let selected = home.project(&local).context("the selected local project does not exist")?;
                ensure!(
                    crate::state::links::Links::load(home).projects_of(cwd).iter().any(|name| name == &selected.name),
                    "run enrollment from the verified checkout linked to this project"
                );
                check_legacy(home, &local)?;
                let source = source_repository(cwd)?;
                let response = server(&link, json!({"action":"head"}))?;
                let binding = response["binding_id"]
                    .as_u64()
                    .filter(|id| *id > 0)
                    .context("the project destination is not approved; use MCP status or owner setup")?;
                ensure!(
                    response["source_repository"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&source)),
                    "the approved source does not match this checkout"
                );
                let destination = response["destination"]
                    .as_str()
                    .filter(|s| super::binding::repo_label(s))
                    .context("the provider did not confirm a safe destination label")?
                    .into();
                link.project = Some(LinkedProject { local, source, binding, destination });
            }
            if user {
                ensure!(link.user_binding.is_none(), "disconnect User explicitly before changing its destination");
                let response = server(&link, json!({"action":"head","user":true}))?;
                link.user_binding = Some(
                    response["binding_id"]
                        .as_u64()
                        .filter(|id| *id > 0)
                        .context("owner-only sync is not separately approved")?,
                );
            }
            // No old scope cursor can become the base for a new binding.
            // Keep the independent scope's acknowledgement and conflict state.
            let mut journal: Journal = load(&journal_path(home), 12 * 1024 * 1024)?.unwrap_or_default();
            if adding_project {
                journal.project = Lane::default();
            }
            if user {
                journal.user = Lane::default();
            }
            save(&journal_path(home), &journal)?;
            let mut status: Status = load(&status_path(home), 64 * 1024)?.unwrap_or_default();
            if adding_project {
                status.project_retry = Retry::default();
            }
            if user {
                status.user_retry = Retry::default();
            }
            status.pending = Some(true);
            status.unavailable = status.project_retry.unavailable || status.user_retry.unavailable;
            save(&status_path(home), &status)?;
            save(&link_path(home), &link)?;
            let _ = fs::remove_file(stamp_path(home));
            drop(_lock);
            kick(home, true);
            show(home)
        }
    }
}

fn share_file(home: &Home, cwd: &Path, selection: super::file_exchange::Selection, if_revision: i64) -> Result<()> {
    ensure!(if_revision >= 0, "revision must be nonnegative");
    selection.key()?;
    let _lock = lock(home, true)?.context("remote connection is busy; try again shortly")?;
    let link: Link = load(&link_path(home), 64 * 1024)?.context("no remote connection")?;
    let binding = link.project.as_ref().context("no enrolled project")?;
    crate::project::check_name(&binding.local)?;
    let project = home.project(&binding.local).context("linked project does not exist")?;
    ensure!(
        crate::state::links::Links::load(home).projects_of(cwd).iter().any(|n| n == &project.name)
            && source_repository(cwd)?.eq_ignore_ascii_case(&binding.source),
        "use the enrolled project's verified checkout"
    );
    check_legacy(home, &binding.local)?;
    // Reconfirm the exact view, binding, and publisher grant before opening local data.
    let status = server(&link, json!({"action":"file_status","selection":selection,"binding_id":binding.binding}))?;
    ensure!(
        status["binding_id"].as_u64() == Some(binding.binding)
            && status["publish"] == true
            && status["destination"].as_str().is_some_and(|d| d.eq_ignore_ascii_case(&binding.destination))
            && status["source_repository"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&binding.source)),
        "destination or file grant changed; no local file was opened"
    );
    let (data, chunks) = super::file_exchange::plan(&project, &selection)?;
    let current = status["current_revision"].as_i64().context("missing view revision")?;
    let digest = |p: &super::file_exchange::Projection| {
        Ok::<_, anyhow::Error>(files::digest(serde_json::to_string(p)?.as_bytes()))
    };
    if current > 0 && status["digest"].as_str() == Some(digest(&data)?.as_str()) {
        // Exact committed edition: no network or provider scan per chunk.
        println!("Published {} for {} at revision {}.", selection.representation.name(), selection.reference, current);
        return Ok(());
    }
    ensure!(
        current == if_revision,
        "another file view already exists at revision {current}; inspect it before replacing"
    );
    for (part, projection) in chunks {
        // Recover after interruption without re-sending acknowledged bytes.
        let status = server(&link, json!({"action":"file_status","selection":part,"binding_id":binding.binding}))?;
        ensure!(
            status["binding_id"] == binding.binding
                && status["publish"] == true
                && status["destination"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&binding.destination))
                && status["source_repository"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&binding.source)),
            "publishing destination changed"
        );
        let previous = status["current_revision"].as_i64().context("missing chunk revision")?;
        if previous > 0 {
            ensure!(
                status["digest"].as_str() == Some(digest(&projection)?.as_str()),
                "previously staged chunk disagrees with this edition"
            );
        } else {
            publish_file_view(&link, binding.binding, &part, 0, &projection)?;
        }
    }
    let revision = publish_file_view(&link, binding.binding, &selection, if_revision, &data)?;
    println!("Published {} for {} at revision {}.", selection.representation.name(), selection.reference, revision);
    Ok(())
}
fn publish_file_view(
    link: &Link,
    binding: u64,
    selection: &super::file_exchange::Selection,
    expected: i64,
    data: &super::file_exchange::Projection,
) -> Result<i64> {
    let operation = files::digest(&serde_json::to_vec(&(selection, binding, expected, data))?);
    let ack: Put = serde_json::from_value(server(
        link,
        json!({"action":"publish_file","binding_id":binding,"selection":selection,
        "operation":operation,"expected_revision":expected,"data":data}),
    )?)?;
    match ack {
        Put::Written { revision, digest } => {
            ensure!(
                digest == files::digest(serde_json::to_string(data)?.as_bytes()),
                "provider acknowledgement did not match the published view"
            );
            Ok(revision)
        }
        Put::Conflict { current_revision } => {
            anyhow::bail!("another file view already exists at revision {current_revision}; no copy was replaced")
        }
    }
}

fn check_legacy(home: &Home, local: &str) -> Result<()> {
    ensure!(
        crate::sync::Config::load(home).is_none_or(|legacy| legacy.skip.iter().any(|s| s.eq_ignore_ascii_case(local))),
        "exclude this project from legacy pg sync before enrolling it in remote sync"
    );
    Ok(())
}

fn source_repository(cwd: &Path) -> Result<String> {
    let out = Command::new("git")
        .args(["config", "--get-all", "remote.origin.url"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    let text = String::from_utf8(out.stdout)?;
    let mut lines = text.lines();
    let s = lines.next().context("the checkout does not have an unambiguous GitHub origin")?;
    ensure!(out.status.success() && lines.next().is_none(), "the checkout does not have an unambiguous GitHub origin");
    let repository = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("git@github.com:"))
        .or_else(|| s.strip_prefix("ssh://git@github.com/"))
        .context("the checkout origin must be on GitHub")?;
    let repository = repository.strip_suffix(".git").unwrap_or(repository);
    ensure!(super::binding::repo_label(repository), "invalid GitHub repository link");
    Ok(repository.into())
}

pub fn summary(home: &Home) -> Option<(String, bool)> {
    let link: Link = load(&link_path(home), 64 * 1024).ok().flatten()?;
    let status: Status = load(&status_path(home), 64 * 1024).ok().flatten().unwrap_or_default();
    let scopes = match (link.project, link.user_binding) {
        (Some(p), Some(_)) => format!("{} and owner-only User", p.destination),
        (Some(p), None) => p.destination,
        (None, Some(_)) => "owner-only User".into(),
        _ => return None,
    };
    let text = if status.unavailable {
        "offline or authorization unavailable".into()
    } else if status.conflicts > 0 {
        format!("{} preserved conflicts; run pg sync remote", status.conflicts)
    } else if status.pending == Some(true) {
        "catch-up pending".into()
    } else {
        status
            .successful
            .map(|t| format!("last synced {}", crate::output::date_time(t)))
            .unwrap_or_else(|| "first sync pending".into())
    };
    Some((format!("{scopes}: {text}"), status.unavailable || status.conflicts > 0))
}

fn show(home: &Home) -> Result<()> {
    let Some(link): Option<Link> = load(&link_path(home), 64 * 1024)? else {
        println!("Remote memory is not connected on this device.");
        return Ok(());
    };
    if let Some(p) = link.project {
        println!(
            "Project {}: {} → {} (source {})",
            p.local,
            home.projects_dir().join(p.local.as_str()).display(),
            p.destination,
            p.source
        );
    }
    if link.user_binding.is_some() {
        println!("User: {} (independently authorized)", home.root.join("user").display());
    }
    let s: Status = load(&status_path(home), 64 * 1024)?.unwrap_or_default();
    if let Some(t) = s.successful {
        println!("Last successful sync: {}", crate::output::date_time(t));
    } else {
        println!("Last successful sync: unknown");
    }
    if s.unavailable {
        println!("Provider unavailable. Local notes remain available; this device retries while Paragma is open.");
    }
    if s.pending == Some(true) {
        println!("Catch-up pending. Delivery continues while Paragma is open.");
        if s.project_retry.waiting(true) {
            println!("Project is waiting for the provider's retry interval.");
        }
        if s.user_retry.waiting(true) {
            println!("User is waiting for the provider's retry interval.");
        }
    }
    if s.conflicts > 0 {
        println!(
            "{} conflicts retained locally. Inspect {} without deleting either version.",
            s.conflicts,
            root(home).join("conflicts").display()
        );
    }
    if s.local_collisions > 0 {
        println!(
            "{} Project note paths have multiple local spellings. Review and resolve those names to sync them.",
            s.local_collisions,
        );
    }
    if s.pending_paths > 0 {
        println!(
            "{} incoming Project notes are waiting for a unique local path. The device will recheck automatically.",
            s.pending_paths,
        );
    }
    if s.path_reviews > 0 {
        println!(
            "{} Project notes still differ after recheck. Review their parked remote revisions in {}.",
            s.path_reviews,
            root(home).join("conflicts").join("project").display(),
        );
    }
    Ok(())
}

fn lock(home: &Home, create: bool) -> Result<Option<File>> {
    let root = root(home);
    if create && !root.exists() {
        fs::create_dir_all(root.parent().context("invalid local memory directory")?)?;
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(&root) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    let resolved = root.canonicalize()?;
    super::private_storage(&resolved)?;
    ensure!(root.symlink_metadata()?.is_dir(), "remote sync state requires a real directory");
    let path = root.join("lock");
    let mut o = OpenOptions::new();
    o.create(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = o.open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn server(link: &Link, value: Value) -> Result<Value> {
    let token = read_credential(&link.token_file)?;
    let (code, response) =
        transport::replica_json(&format!("{}/replica", link.endpoint), &token, &value, link.fixture)?;
    ensure!(code == 200, "remote memory is temporarily unavailable or this device was revoked");
    Ok(response)
}

fn stamp(p: &Path) -> Option<SystemTime> {
    fs::metadata(p).ok()?.modified().ok()
}

/// Hot path: no directory walk, service discovery, or network call here.
pub fn kick(home: &Home, dirty: bool) {
    if std::env::var_os("PARAGMA_NO_SYNC").is_some() || !link_path(home).is_file() {
        return;
    }
    if dirty {
        let _ = files::write_private_atomic(&dirty_path(home), &now().to_be_bytes());
    }
    let since = stamp(&stamp_path(home)).and_then(|t| t.elapsed().ok());
    if since.is_some_and(|e| e < CHECK_AFTER) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let Ok(Some(_lock)) = lock(home, false) else { return };
    let since = stamp(&stamp_path(home)).and_then(|t| t.elapsed().ok());
    if since.is_some_and(|e| e < CHECK_AFTER) {
        return;
    }
    if files::write_private_atomic(&stamp_path(home), &now().to_be_bytes()).is_err() {
        return;
    }
    drop(_lock);
    let mut command = Command::new(exe);
    command
        .args(["sync", "remote", "background"])
        .env("PARAGMA_HOME", &home.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = crate::sync::detach(&mut command);
}

pub fn scan_user_stamp(home: &Home) -> Option<crate::project::personal::StoreStamp> {
    // The atomically replaced manifest is the durable receipt. A later
    // network/write failure cannot suppress a User UI refresh for a
    // successful earlier apply, or make a retry that imports nothing stale.
    Personal::store_stamp(home)
}

fn worker(home: &Home, manual: bool) -> Result<()> {
    let Some(link): Option<Link> = load(&link_path(home), 64 * 1024)? else { return Ok(()) };
    if !manual && std::env::var_os("PARAGMA_NO_SYNC").is_some() {
        return Ok(());
    }
    let Some(_lock) = lock(home, false)? else {
        ensure!(!manual, "remote sync is working; try again shortly");
        return Ok(());
    };
    // Revocation/disconnect after an earlier worker launch prevents I/O.
    let Some(fresh): Option<Link> = load(&link_path(home), 64 * 1024)? else { return Ok(()) };
    ensure!(
        fresh.endpoint == link.endpoint && fresh.token_file == link.token_file,
        "remote link changed before this sync started"
    );
    let mut status: Status = load(&status_path(home), 64 * 1024)?.unwrap_or_default();
    status.tried = now();
    let mut j: Journal = load(&journal_path(home), 12 * 1024 * 1024)?.unwrap_or_default();
    if manual {
        j.project.last_scan = 0;
        j.project.last_recheck = 0;
        j.user.last_scan = 0;
    }
    let mut pulled = 0;
    let mut pushed = 0;
    let mut pending = false;
    let mut diagnostics = Vec::new();
    if let Some(p) = &fresh.project {
        match check_legacy(home, &p.local)
            .and_then(|()| home.project(&p.local).context("linked project not found"))
            .and_then(|project| {
                cycle_with_retry(
                    home,
                    &fresh,
                    Resource::Project(project),
                    p.binding,
                    &mut j.project,
                    &mut status.project_retry,
                    manual,
                )
            }) {
            Ok(outcome) => {
                pulled += outcome.received;
                pushed += outcome.sent;
                pending |= outcome.pending;
            }
            Err(e) => diagnostics.push(e),
        }
    }
    if let Some(id) = fresh.user_binding {
        match cycle_with_retry(home, &fresh, Resource::User, id, &mut j.user, &mut status.user_retry, manual) {
            Ok(outcome) => {
                pulled += outcome.received;
                pushed += outcome.sent;
                pending |= outcome.pending;
            }
            Err(e) => diagnostics.push(e),
        }
    }
    save(&journal_path(home), &j)?;
    status.received = pulled;
    status.sent = pushed;
    status.conflicts = j.project.seen.values().chain(j.user.seen.values()).filter(|v| v.conflict).count();
    status.local_collisions = j.project.local_collisions.len();
    status.pending_paths = j.project.pending_paths.values().filter(|p| !p.needs_review).count();
    status.path_reviews = j.project.pending_paths.values().filter(|p| p.needs_review).count();
    status.unavailable = !diagnostics.is_empty() || status.project_retry.unavailable || status.user_retry.unavailable;
    status.pending = pending.then_some(true);
    if !status.unavailable && !pending {
        status.successful = Some(now());
    }
    save(&status_path(home), &status)?;
    if let Some(e) = diagnostics.pop() {
        return Err(e);
    }
    Ok(())
}

enum Resource {
    Project(Project),
    User,
}
impl Resource {
    fn user(&self) -> bool {
        matches!(self, Self::User)
    }
    fn snapshots(&self, home: &Home) -> Result<Snapshots> {
        match self {
            Self::Project(p) => Ok(Snapshots::Project(project_files(p)?)),
            Self::User => Ok(Snapshots::User(
                Personal::load(home)?
                    .records
                    .into_iter()
                    .map(|p| Ok((format!("notes/p{}.md", p.id), encode_user(&p)?)))
                    .collect::<Result<_>>()?,
            )),
        }
    }
}
enum Snapshots {
    Project(ProjectFiles),
    User(BTreeMap<String, String>),
}

struct Delivery {
    received: usize,
    sent: usize,
    pending: bool,
}

fn cycle_with_retry(
    home: &Home,
    link: &Link,
    resource: Resource,
    binding: u64,
    lane: &mut Lane,
    retry: &mut Retry,
    manual: bool,
) -> Result<Delivery> {
    if retry.waiting(manual) {
        return Ok(Delivery { received: 0, sent: 0, pending: true });
    }
    *retry = Retry::default();
    match cycle(home, link, resource, binding, lane) {
        Err(e) => {
            if let Some(delay) = super::idle::retry_delay(&e) {
                let seconds = (delay.as_secs() + u64::from(delay.subsec_nanos() != 0)).clamp(1, 86_400);
                retry.until = Some(now().saturating_add(seconds as i64));
                Ok(Delivery { received: 0, sent: 0, pending: true })
            } else {
                retry.until = Some(now().saturating_add(RETRY_AFTER.as_secs() as i64));
                retry.unavailable = true;
                Err(e)
            }
        }
        success => success,
    }
}

fn cycle(home: &Home, link: &Link, resource: Resource, binding: u64, lane: &mut Lane) -> Result<Delivery> {
    let user = resource.user();
    lane.use_portable_keys()?;
    let head = server(link, json!({"action":"head","user":user}))?;
    ensure!(
        head["binding_id"].as_u64() == Some(binding),
        "the selected binding changed; re-enroll the device explicitly"
    );
    ensure!(head["receive"].as_bool() == Some(true), "this device cannot receive from this scope");
    let upload = head["upload"].as_bool().context("remote scope upload rights are not declared")?;
    let area = if user { Area::User } else { Area::Project };
    let newest = head["revision"].as_i64().context("unknown remote revision")?;
    ensure!(newest >= lane.cursor, "remote revision went backward; inspect the history before reconnecting");
    let mut pulled = 0;
    let mut pushed = 0;
    let mut index = IncomingIndex::default();
    for _ in 0..MAX_CATCHUP_PAGES {
        if lane.cursor >= newest {
            break;
        }
        let page: Page = serde_json::from_value(server(
            link,
            json!({"action":"changes","user":user,"binding_id":binding,"after":lane.cursor}),
        )?)?;
        ensure!(
            page.through > lane.cursor
                && page.records.last().is_none_or(|r| r.revision <= page.through)
                && page.records.len() <= 8,
            "provider did not return a complete increasing change page"
        );
        for item in page.records {
            item.verify()?;
            policy::ordinary(&item.path, &item.markdown, area)?;
            ensure!(
                item.revision > lane.cursor && item.revision <= page.through,
                "out-of-order revision in provider page"
            );
            let key = path_key(&item.path)?;
            let revision = item.revision;
            if let Some(pending) = lane.pending_paths.get(&key).filter(|p| p.revision >= item.revision) {
                ensure!(
                    pending.revision != item.revision || pending.digest == item.digest,
                    "provider changed a parked note revision"
                );
            } else if let Some(seen) = lane.seen.get(&key).filter(|seen| seen.revision >= item.revision) {
                // Earlier successful uploads can be ahead of the receive
                // cursor. A known edition is not a new incoming edit.
                ensure!(
                    seen.revision != item.revision || seen.digest == item.digest,
                    "provider changed an already acknowledged note revision"
                );
            } else {
                pulled += remember_incoming(home, &resource, &mut index, lane, key, item)?;
            }
            lane.cursor = revision;
        }
        lane.cursor = page.through;
        if !page.more {
            break;
        }
    }
    if lane.cursor < newest {
        // The bounded pull did not reach the observed head. Do not claim
        // a completed delivery or upload from a partial local baseline.
        return Ok(Delivery { received: pulled, sent: 0, pending: true });
    }
    // The steady TUI poll only checks the provider's head. Walk eligible
    // local files after a known local edit, initial enrollment, or bounded
    // reconciliation to catch a disabled/dropped filesystem notification.
    let dirty = stamp(&dirty_path(home))
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |t| t.as_secs() as i64);
    let scan_at = now();
    let recheck = match recheck_pending(home, link, &resource, &mut index, binding, lane, (scan_at, dirty)) {
        Err(e) if super::idle::retry_delay(&e).is_some() => return Err(e),
        other => other,
    };
    // A receive-only grant checks pending incoming identities, but never
    // inspects the general local upload inventory or submits local notes.
    if !upload || (lane.last_scan > dirty && scan_at.saturating_sub(lane.last_scan) < RECONCILE_AFTER) {
        return recheck.map(|n| Delivery { received: pulled + n, sent: 0, pending: false });
    }
    if head["publish_brief"].as_bool() == Some(true)
        && let Resource::Project(p) = &resource
    {
        // The only control-plane publication is a typed read-only brief.
        // Current local canonical files are not themselves replica payloads.
        let idx = Index::open(p)?;
        let brief =
            Brief::collect(
                p,
                |path| if idx.is_markdown_attachment(path)? { Ok(None) } else { stable_ordinary(p, path) },
            )?;
        let encoded = serde_json::to_string(&brief)?;
        let digest = files::digest(encoded.as_bytes());
        if head["brief_digest"].as_str() != Some(&digest) {
            let expected = head["brief_revision"].as_i64().context("provider did not declare a brief revision")?;
            let operation = files::digest(format!("replica-work-brief-v1\0{binding}\0{expected}\0{digest}").as_bytes());
            let outcome: Put = serde_json::from_value(server(
                link,
                json!({"action":"publish_brief","binding_id":binding,
                "expected_revision":expected,"operation":operation,"brief":brief}),
            )?)?;
            if let Put::Written { revision, digest: ack } = outcome {
                ensure!(revision > expected && ack == digest, "work brief acknowledgement did not match");
            }
        }
    }
    let snapshots = resource.snapshots(home)?;
    let keys: Vec<&String> = match &snapshots {
        Snapshots::Project(records) => {
            lane.local_collisions.clone_from(&records.collisions);
            records
                .eligible
                .iter()
                .filter(|(key, (display, stamp))| {
                    !lane.pending_paths.contains_key(*key) && lane.scanned.get(display) != Some(stamp)
                })
                .map(|(key, _)| key)
                .collect()
        }
        Snapshots::User(notes) => notes
            .iter()
            .filter(|(key, body)| {
                !lane.seen.get(*key).is_some_and(|v| v.conflict || v.local_digest() == files::digest(body.as_bytes()))
            })
            .map(|(key, _)| key)
            .collect(),
    };
    let mut backlog = keys.len() > 160;
    for key in keys.into_iter().take(160) {
        let (display, local, stamp) = match (&snapshots, &resource) {
            (Snapshots::Project(records), Resource::Project(project)) => {
                let (display, stamp) = &records.eligible[key];
                (display, stable_ordinary(project, display)?, Some(stamp))
            }
            (Snapshots::User(notes), Resource::User) => (key, notes.get(key).cloned(), None),
            _ => unreachable!("a snapshot belongs to its resource"),
        };
        let Some(body) = local else { continue };
        let digest = files::digest(body.as_bytes());
        let known = lane.seen.get(key);
        if !known.is_some_and(|v| v.conflict || v.local_digest() == digest) {
            let expected = known.map_or(0, |v| v.revision);
            let operation = files::digest(format!("replica-v1\0{binding}\0{expected}\0{display}\0{digest}").as_bytes());
            let mutation = Mutation { operation, path: display.clone(), expected_revision: expected, markdown: body };
            if mutation.validate().is_err() || policy::ordinary(&mutation.path, &mutation.markdown, area).is_err() {
                if let Some(s) = stamp {
                    lane.scanned.insert(display.clone(), s.clone());
                }
                continue;
            }
            match serde_json::from_value::<Put>(server(
                link,
                json!({"action":"put","user":user,"binding_id":binding,"mutation":mutation}),
            )?)? {
                Put::Written { revision, digest: ack } => {
                    ensure!(revision > expected && ack == digest, "remote write acknowledgement did not match");
                    lane.seen.insert(key.clone(), Seen { revision, digest, local_digest: None, conflict: false });
                    pushed += 1;
                }
                Put::Conflict { .. } => {
                    backlog = true;
                    continue;
                }
            }
        }
        if let Some(s) = stamp {
            lane.scanned.insert(display.clone(), s.clone());
        }
    }
    if !backlog {
        lane.last_scan = scan_at;
    }
    recheck.map(|n| Delivery { received: pulled + n, sent: pushed, pending: backlog })
}

fn remember_incoming(
    home: &Home,
    resource: &Resource,
    index: &mut IncomingIndex,
    lane: &mut Lane,
    key: String,
    item: Record,
) -> Result<usize> {
    let previous = lane.seen.get(&key);
    let waiting = lane.pending_paths.get(&key);
    let already_diverged = previous.is_some_and(|s| s.conflict);
    let accept_write = !already_diverged && !waiting.is_some_and(|p| p.needs_review);
    let before = previous.filter(|s| !s.conflict).map(Seen::local_digest);
    let applied = apply(home, resource, index, &item, before, accept_write, &mut lane.scanned)?;
    let (local, wrote) = match applied {
        Applied::Wrote(digest) => (Some(digest), 1),
        Applied::Same(digest) => (Some(digest), 0),
        Applied::Ambiguous | Applied::Conflict(_)
            if !resource.user() && !already_diverged && (waiting.is_some() || applied == Applied::Ambiguous) =>
        {
            // Save the exact edition before advancing its lane. Keep the
            // last applied baseline independently of the parked revision.
            keep_conflict(home, resource.user(), &item)?;
            let needs_review = matches!(applied, Applied::Conflict(_)) || waiting.is_some_and(|p| p.needs_review);
            let checked_local = match applied {
                Applied::Conflict(digest) => Some(digest.unwrap_or_default()),
                _ => waiting.and_then(|p| p.checked_local.clone()),
            };
            lane.pending_paths.insert(
                key,
                PendingPath {
                    path: item.path,
                    revision: item.revision,
                    digest: item.digest,
                    needs_review,
                    checked_local,
                },
            );
            return Ok(0);
        }
        Applied::Ambiguous | Applied::Conflict(_) => {
            keep_conflict(home, resource.user(), &item)?;
            (None, 0)
        }
    };
    lane.pending_paths.remove(&key);
    let conflict = local.is_none();
    let local_digest = local.filter(|digest| digest != &item.digest);
    lane.seen.insert(key, Seen { revision: item.revision, digest: item.digest, local_digest, conflict });
    Ok(wrote)
}

fn recheck_pending(
    home: &Home,
    link: &Link,
    resource: &Resource,
    index: &mut IncomingIndex,
    binding: u64,
    lane: &mut Lane,
    (at, dirty): (i64, i64),
) -> Result<usize> {
    let Resource::Project(project) = resource else { return Ok(0) };
    if lane.pending_paths.is_empty()
        || (lane.last_recheck > dirty && at.saturating_sub(lane.last_recheck) < RECONCILE_AFTER)
    {
        return Ok(0);
    }
    let old_recheck = std::mem::replace(&mut lane.last_recheck, at);
    let after = lane.recheck_after.as_ref();
    let keys: Vec<_> = lane
        .pending_paths
        .keys()
        .filter(|k| after.is_none_or(|a| *k > a))
        .chain(lane.pending_paths.keys().filter(|k| after.is_some_and(|a| *k <= a)))
        .take(PATHS_PER_RECHECK)
        .cloned()
        .collect();
    let mut pulled = 0;
    let mut diagnostic = None;
    for key in keys {
        let old_cursor = lane.recheck_after.replace(key.clone());
        let result = (|| {
            let pending = &lane.pending_paths[&key];
            let ProjectDisplay::Unique(display) = project_display(project, &pending.path)? else { return Ok(0) };
            let observed = if pending.needs_review {
                let actual = observed_project_digest(project, &display)?.unwrap_or_default();
                if pending.checked_local.as_ref() == Some(&actual) {
                    return Ok(0);
                }
                Some(actual)
            } else {
                None
            };
            // A private on-disk conflict copy is evidence, not authority
            // to write. Check the current provider edition under the same
            // approved Project binding before trying to use it.
            let response = server(link, json!({"action":"recheck_project","binding_id":binding,"path":pending.path}))?;
            let note: Option<Record> =
                serde_json::from_value(response.get("note").context("missing recovery response")?.clone())?;
            let Some(note) = note else {
                let actual = match observed {
                    Some(digest) => digest,
                    None => observed_project_digest(project, &display)?.unwrap_or_default(),
                };
                let review = lane.pending_paths.get_mut(&key).expect("selected pending note");
                review.needs_review = true;
                review.checked_local = Some(actual);
                return Ok(0);
            };
            ensure!(
                path_key(&note.path)? == key
                    && note.revision >= pending.revision
                    && (note.revision != pending.revision || note.digest == pending.digest),
                "provider did not confirm the parked note identity and revision"
            );
            // This private lookup does not advance the global receive cursor.
            remember_incoming(home, resource, index, lane, key, note)
        })();
        match result {
            Ok(n) => pulled += n,
            Err(e) if super::idle::retry_delay(&e).is_some() => {
                // Leave the waiting identity next in order. Earlier
                // successful repairs in this pass remain durable.
                lane.last_recheck = old_recheck;
                lane.recheck_after = old_cursor;
                return Err(e);
            }
            Err(e) => diagnostic = Some(e),
        }
    }
    diagnostic.map_or(Ok(pulled), Err)
}

#[derive(Default)]
struct ProjectFiles {
    eligible: BTreeMap<String, (String, Stamp)>,
    collisions: BTreeSet<String>,
}

fn project_files(project: &Project) -> Result<ProjectFiles> {
    let mut out = ProjectFiles::default();
    let boundary = ProjectBoundary::for_project(&project.dir);
    fn visit(
        dir: &Path,
        rel: &str,
        out: &mut ProjectFiles,
        boundary: Option<&ProjectBoundary>,
        depth: u8,
    ) -> Result<()> {
        ensure!(depth <= 9, "local scope exceeds replica scan limits");
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') || name.ends_with("-archive") || name.eq_ignore_ascii_case("transcripts") {
                continue;
            }
            let rel = if rel.is_empty() { name.to_string() } else { format!("{rel}/{name}") };
            let p = entry.path();
            let m = p.symlink_metadata()?;
            if m.is_dir() && not_link(&m) {
                visit(&p, &rel, out, boundary, depth + 1)?;
            } else if ordinary(&m)
                && policy::ordinary_path(&rel, Area::Project).is_ok()
                && m.len() <= MAX_NOTE_BYTES as u64
                && !boundary.is_some_and(|b| b.excludes_with_metadata(&p, &m))
            {
                let key = path_key(&rel)?;
                if !out.collisions.contains(&key) {
                    if out.eligible.remove(&key).is_some() {
                        out.collisions.insert(key);
                    } else {
                        ensure!(
                            out.eligible.len() + out.collisions.len() < 8_000,
                            "local scope exceeds replica scan limits"
                        );
                        out.eligible.insert(key, (rel, inspect(&m)?));
                    }
                }
            }
        }
        Ok(())
    }
    let root = project.dir.symlink_metadata()?;
    ensure!(root.is_dir() && not_link(&root), "project memory must be a real directory");
    visit(&project.dir, "", &mut out, boundary.as_ref(), 0)?;
    let originals = Index::open(project)?.markdown_attachments()?;
    out.eligible.retain(|k, _| !originals.contains(k));
    Ok(out)
}

fn inspect(m: &fs::Metadata) -> Result<Stamp> {
    Ok(Stamp { size: m.len(), nanos: m.modified()?.duration_since(SystemTime::UNIX_EPOCH)?.as_nanos() })
}
fn not_link(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !m.is_symlink()
}
fn ordinary(m: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.nlink() != 1 {
            return false;
        }
    }
    m.is_file() && not_link(m)
}

fn inside(project: &Project, path: &str, make: bool) -> Result<Option<PathBuf>> {
    path_key(path)?;
    let root = project.dir.symlink_metadata()?;
    ensure!(root.is_dir() && not_link(&root), "project memory must be a real directory");
    let mut dir = project.dir.clone();
    let mut names = path.split('/').peekable();
    while let Some(name) = names.next() {
        dir.push(name);
        if names.peek().is_none() {
            return Ok(Some(dir));
        }
        match dir.symlink_metadata() {
            Ok(m) => ensure!(m.is_dir() && not_link(&m), "replica directories cannot be links"),
            Err(e) if e.kind() == io::ErrorKind::NotFound && make => fs::create_dir(&dir)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

pub(crate) fn shareable_path(path: &str) -> Result<()> {
    policy::ordinary_path(path, Area::Project)
}

pub(crate) fn stable_project_indexed(project: &Project, path: &str, index: &Index) -> Result<Option<String>> {
    ensure!(!index.is_markdown_attachment(path)?, "managed file is not an ordinary note");
    stable_ordinary(project, path)
}
fn stable_ordinary(project: &Project, path: &str) -> Result<Option<String>> {
    Ok(stable_project_snapshot(project, path)?.map(|(body, _)| body))
}

fn stable_project_snapshot(project: &Project, path: &str) -> Result<Option<(String, fs::Metadata)>> {
    let Some(p) = inside(project, path, false)? else { return Ok(None) };
    let pre = match p.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(ordinary(&pre) && pre.len() <= MAX_NOTE_BYTES as u64, "replica note is not a bounded ordinary file");
    ensure!(
        !ProjectBoundary::for_project(&project.dir).is_some_and(|b| b.excludes_with_metadata(&p, &pre)),
        "replica note is outside project memory"
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(&p)?;
    let before = file.metadata()?;
    ensure!(
        ordinary(&before) && same_file(&before, &pre) && inspect(&before)? == inspect(&pre)?,
        "replica note changed before opening"
    );
    let mut text = String::new();
    (&file).take(MAX_NOTE_BYTES as u64 + 1).read_to_string(&mut text)?;
    let after = file.metadata()?;
    let live = p.symlink_metadata()?;
    ensure!(
        ordinary(&live)
            && same_file(&after, &live)
            && inspect(&before)? == inspect(&after)?
            && inspect(&after)? == inspect(&live)?
            && text.len() as u64 == after.len(),
        "replica note is incomplete or changed while reading"
    );
    Ok(Some((text, after)))
}

fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (a.dev(), a.ino()) == (b.dev(), b.ino())
    }
    #[cfg(not(unix))]
    {
        a.created().ok() == b.created().ok()
    }
}

// Resolve only the requested portable identity and preserve the spelling
// already on disk. Ambiguous siblings are branches, not global failures:
// a unique full match still wins; a new file under two indistinguishable
// folders or two matching files is parked without rewriting either one.
#[derive(Debug, PartialEq, Eq)]
enum ProjectDisplay {
    Unique(String),
    Ambiguous,
    Blocked,
}

fn project_display(project: &Project, path: &str) -> Result<ProjectDisplay> {
    path_key(path)?;
    let meta = project.dir.symlink_metadata()?;
    ensure!(meta.is_dir() && not_link(&meta), "project memory must be a real directory");
    let mut directories = vec![(project.dir.clone(), String::new())];
    let mut remaining = path.split('/').peekable();
    let mut inspected = 0;
    while let Some(part) = remaining.next() {
        let key = crate::project::personal::fold(part);
        let leaf = remaining.peek().is_none();
        let mut matches = Vec::new();
        for (directory, prefix) in &directories {
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                inspected += 1;
                if inspected > 24_000 {
                    return Ok(ProjectDisplay::Blocked);
                }
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if !has_folded_name(name, &key) {
                    continue;
                }
                let metadata = entry.path().symlink_metadata()?;
                if !(if leaf { ordinary(&metadata) } else { metadata.is_dir() && not_link(&metadata) }) {
                    return Ok(ProjectDisplay::Blocked);
                }
                let display = if prefix.is_empty() { name.to_string() } else { format!("{prefix}/{name}") };
                matches.push((entry.path(), display));
                if matches.len() > 16 {
                    return Ok(ProjectDisplay::Ambiguous);
                }
            }
        }
        if matches.is_empty() {
            if directories.len() != 1 {
                return Ok(ProjectDisplay::Ambiguous);
            }
            let suffix = std::iter::once(part).chain(remaining).collect::<Vec<_>>().join("/");
            let prefix = &directories[0].1;
            let display = if prefix.is_empty() { suffix } else { format!("{prefix}/{suffix}") };
            return Ok(project_spelling(display));
        }
        if leaf {
            if matches.len() != 1 {
                return Ok(ProjectDisplay::Ambiguous);
            }
            let (_, display) = matches.pop().expect("one project note");
            return Ok(project_spelling(display));
        }
        directories = matches;
    }
    Ok(ProjectDisplay::Blocked)
}

fn has_folded_name(name: &str, folded: &str) -> bool {
    let name = name.trim();
    if name.is_ascii() && folded.is_ascii() {
        name.eq_ignore_ascii_case(folded)
    } else {
        crate::project::personal::fold(name) == folded
    }
}

fn project_spelling(display: String) -> ProjectDisplay {
    if policy::ordinary_path(&display, Area::Project).is_ok() {
        ProjectDisplay::Unique(display)
    } else {
        ProjectDisplay::Blocked
    }
}

fn observed_project_digest(project: &Project, display: &str) -> Result<Option<String>> {
    Ok(stable_ordinary(project, display)?.as_ref().map(|body| files::digest(body.as_bytes())))
}

#[derive(PartialEq, Eq)]
enum Applied {
    Wrote(String),
    Same(String),
    Ambiguous,
    Conflict(Option<String>),
}

/// One canonical index per Project receive cycle. The first open reconciles
/// the on-disk project; subsequent arrivals affect only their own entry.
#[derive(Default)]
struct IncomingIndex(Option<Index>);

impl IncomingIndex {
    fn project(&mut self, project: &Project) -> Result<&mut Index> {
        if self.0.is_none() {
            self.0 = Some(Index::open(project)?);
        }
        Ok(self.0.as_mut().expect("project index opened"))
    }
}

fn index_project_receipt(
    index: &mut Index,
    project: &Project,
    display: &str,
    markdown: &str,
    arrival: bool,
    scanned: &mut BTreeMap<String, Stamp>,
) -> Result<()> {
    let mut stamp = None;
    index.refresh_received(project, display, markdown, arrival, || {
        let snapshot = stable_project_snapshot(project, display)?;
        stamp = snapshot.as_ref().map(|(_, meta)| inspect(meta)).transpose()?;
        Ok(snapshot)
    })?;
    // The upload scan can skip this exact edition, not the path's next
    // edit. Record only the same file stamp that the index accepted.
    scanned.insert(display.into(), stamp.context("indexed note has no verified file stamp")?);
    Ok(())
}

fn apply(
    home: &Home,
    resource: &Resource,
    index: &mut IncomingIndex,
    note: &Record,
    previous: Option<&str>,
    allow_write: bool,
    scanned: &mut BTreeMap<String, Stamp>,
) -> Result<Applied> {
    let area = if resource.user() { Area::User } else { Area::Project };
    note.verify()?;
    policy::ordinary(&note.path, &note.markdown, area)?;
    match resource {
        Resource::Project(p) => {
            let _held = WriteLock::take(&p.meta_dir())?;
            let display = match project_display(p, &note.path)? {
                ProjectDisplay::Unique(display) => display,
                ProjectDisplay::Ambiguous => return Ok(Applied::Ambiguous),
                ProjectDisplay::Blocked => return Ok(Applied::Conflict(None)),
            };
            if index.project(p)?.is_markdown_attachment(&display)? {
                return Ok(Applied::Conflict(None));
            }
            let actual = observed_project_digest(p, &display)?;
            if actual.as_deref() == Some(&note.digest) {
                // This might be a retry after the durable file was
                // written but indexing did not finish. Never checkpoint
                // the receipt while its matching note is unindexed.
                index_project_receipt(index.project(p)?, p, &display, &note.markdown, false, scanned)?;
                return Ok(Applied::Same(note.digest.clone()));
            }
            if !allow_write || actual.as_deref() != previous {
                return Ok(Applied::Conflict(actual));
            }
            let index = index.project(p)?;
            // Keep the chosen spelling and the edition checked under the
            // cooperating write lock. An observable external change is a
            // conflict rather than a newly created sibling.
            match project_display(p, &note.path)? {
                ProjectDisplay::Unique(again) if again == display => (),
                ProjectDisplay::Ambiguous => return Ok(Applied::Ambiguous),
                _ => return Ok(Applied::Conflict(actual)),
            }
            let latest = observed_project_digest(p, &display)?;
            if latest != actual {
                return Ok(Applied::Conflict(latest));
            }
            let dest = inside(p, &display, true)?.context("note has no destination")?;
            files::write_private_durable(&dest, note.markdown.as_bytes())?;
            index_project_receipt(index, p, &display, &note.markdown, true, scanned)?;
            Ok(Applied::Wrote(note.digest.clone()))
        }
        Resource::User => {
            let incoming = policy::read_user(&note.path, &note.markdown)?;
            Personal::change(home, |memory| {
                let before = memory
                    .records
                    .iter()
                    .find(|p| p.id == incoming.id)
                    .map(encode_user)
                    .transpose()?
                    .map(|s| files::digest(s.as_bytes()));
                let projected = memory.project_synced(incoming)?;
                let local = files::digest(encode_user(&projected)?.as_bytes());
                if before.as_deref() == Some(&local) {
                    return Ok(Applied::Same(local));
                }
                if !allow_write || before.as_deref() != previous {
                    return Ok(Applied::Conflict(before));
                }
                memory.adopt_synced(projected)?;
                Ok(Applied::Wrote(local))
            })
        }
    }
}

fn keep_conflict(home: &Home, user: bool, note: &Record) -> Result<()> {
    let dir = root(home).join("conflicts").join(if user { "user" } else { "project" });
    let identity = files::digest(format!("{}\0{}\0{}", note.path, note.revision, note.digest).as_bytes());
    save(&dir.join(format!("{identity}.json")), note)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_snapshot_keeps_its_own_stamp_when_an_editor_changes_equal_length_text() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = Project { name: "atlas".into(), dir: dir.path().to_path_buf() };
        let path = project.dir.join("overview.md");
        let earlier = "# Quay A is ready.\n";
        let later = "# Quay B is ready.\n";
        assert_eq!(earlier.len(), later.len());
        fs::write(&path, earlier)?;
        let mut index = Index::open(&project)?;
        let before = stable_project_snapshot(&project, "overview.md")?.expect("regular fixture note");
        let later_at = before.1.modified()? + Duration::from_secs(5);
        index.refresh_received(&project, "overview.md", earlier, true, || {
            fs::write(&path, later)?;
            OpenOptions::new().write(true).open(&path)?.set_modified(later_at)?;
            Ok(Some(before))
        })?;
        let title = |index: &Index| -> Result<String> {
            Ok(index.db.query_row("SELECT title FROM notes WHERE path = 'overview.md'", [], |row| row.get(0))?)
        };
        assert!(title(&index)?.contains("Quay A"));
        index.sync(&project)?;
        assert!(title(&index)?.contains("Quay B"));
        Ok(())
    }

    #[test]
    fn each_arrival_is_indexed_and_matching_file_repairs_a_missing_index_entry() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = Home { root: dir.path().to_path_buf() };
        let project = Project { name: "atlas".into(), dir: dir.path().join("atlas") };
        fs::create_dir(&project.dir)?;
        fs::write(project.dir.join("overview.md"), "The quay inventory.")?;
        let path = project.dir.clone();
        let resource = Resource::Project(project);
        let mut index = IncomingIndex::default();
        let mut scanned = BTreeMap::new();
        for (name, text, revision, already_saved) in [
            ("quay.md", "The second quay report.", 1, false),
            ("signal.md", "The flood signal checklist.", 2, false),
            ("berth.md", "The southern berth is open.", 3, true),
        ] {
            if already_saved {
                // Only the file save completed on the earlier attempt.
                fs::write(path.join(name), text)?;
                assert!(index.0.as_ref().unwrap().note_by_path(name)?.is_none());
            }
            let digest = files::digest(text.as_bytes());
            let item =
                Record { path: name.into(), markdown: text.into(), digest: digest.clone(), revision, updated_at: 1 };
            let applied = apply(&home, &resource, &mut index, &item, None, true, &mut scanned)?;
            assert!(if already_saved {
                matches!(applied, Applied::Same(d) if d == digest)
            } else {
                matches!(applied, Applied::Wrote(d) if d == digest)
            });
            assert!(index.0.as_ref().unwrap().note_by_path(name)?.is_some());
            assert_eq!(fs::read_to_string(path.join(name))?, text);
            assert!(scanned.get(name) == Some(&inspect(&path.join(name).symlink_metadata()?)?));
        }
        let arrived = index.0.as_ref().unwrap().arrived_since(0)?;
        assert!(arrived.iter().any(|(name, gone)| name == "quay.md" && !gone));
        assert!(arrived.iter().any(|(name, gone)| name == "signal.md" && !gone));
        let Resource::Project(project) = resource else { unreachable!() };
        let connection = index.project(&project)?;
        fs::remove_file(path.join("quay.md"))?;
        assert!(connection.refresh_received(&project, "quay.md", "new receipt", true, || Ok(None)).is_err());
        assert!(connection.note_by_path("quay.md")?.is_some());
        assert_eq!(connection.arrived_since(0)?, arrived);
        Ok(())
    }

    #[test]
    fn replica_name_matching_retains_unicode_and_ascii_identity() {
        for (a, b) in [
            ("Harbor.md", "harbor.md"),
            (" ＨＡＲＢＯＲ.md ", "harbor.md"),
            ("İş.md", "i\u{307}ş.md"),
            ("Harbors.md", "harbor.md"),
            ("港.md", "harbor.md"),
        ] {
            let key = crate::project::personal::fold(b);
            assert_eq!(has_folded_name(a, &key), crate::project::personal::fold(a) == key);
        }
    }
    #[test]
    fn ambiguous_full_local_note_is_parked_without_hiding_an_unrelated_note() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project { name: "atlas".into(), dir: dir.path().to_path_buf() };
        fs::create_dir(dir.path().join("Notes")).unwrap();
        fs::write(dir.path().join("Notes/Quay.md"), "Morning quay update.").unwrap();
        if dir.path().join("notes").exists() {
            // This volume stores both spellings as one directory, so there
            // cannot be two separate entries for this ordinary scenario.
            return;
        }
        fs::create_dir(dir.path().join("notes")).unwrap();
        fs::write(dir.path().join("notes/quay.md"), "Afternoon quay update.").unwrap();
        fs::write(dir.path().join("notes/Signals.md"), "Ordinary signal update.").unwrap();
        let observed = project_files(&project).unwrap();
        assert_eq!(observed.collisions, BTreeSet::from(["notes/quay.md".into()]));
        assert!(!observed.eligible.contains_key("notes/quay.md"));
        assert_eq!(project_display(&project, "notes/quay.md").unwrap(), ProjectDisplay::Ambiguous);
        assert_eq!(
            project_display(&project, "Notes/signals.md").unwrap(),
            ProjectDisplay::Unique("notes/Signals.md".into()),
        );
    }

    #[test]
    fn owner_manifest_receipt_survives_failure_after_an_earlier_local_commit() {
        let d = tempfile::tempdir().unwrap();
        let home = Home { root: d.path().to_path_buf() };
        let p = crate::project::personal::Preference {
            id: 1,
            text: "Prefer a written launch checklist.".into(),
            title: None,
            category: "General".into(),
            tags: vec![],
            origin: crate::project::personal::Origin::Stated,
            source: "Synthetic owner request".into(),
            reason: None,
            example: None,
            created: 1,
            updated: 1,
        };
        let p = crate::project::personal::Preference { category: "Shipping".into(), ..p };
        let markdown = encode_user(&p).unwrap();
        let digest = files::digest(markdown.as_bytes());
        let record = Record { path: "notes/p1.md".into(), markdown, digest, revision: 1, updated_at: 2 };
        assert!(scan_user_stamp(&home).is_none());
        Personal::change(&home, |memory| {
            memory.add_label(crate::project::personal::Label::Category, "shipping")?;
            Ok(())
        })
        .unwrap();
        let ordinary_next_phase = || -> Result<()> {
            assert!(matches!(
                apply(
                    &home,
                    &Resource::User,
                    &mut IncomingIndex::default(),
                    &record,
                    None,
                    true,
                    &mut BTreeMap::new()
                )?,
                Applied::Wrote(_)
            ));
            anyhow::bail!("synthetic subsequent provider outage")
        };
        assert!(ordinary_next_phase().is_err());
        assert!(scan_user_stamp(&home).is_some());
        let note = Personal::read_note(&home, 1).unwrap();
        let local = files::digest(encode_user(&note).unwrap().as_bytes());
        assert_ne!(local, record.digest);
        assert!(matches!(
            apply(
                &home,
                &Resource::User,
                &mut IncomingIndex::default(),
                &record,
                None,
                true,
                &mut BTreeMap::new()
            ).unwrap(),
            Applied::Same(d) if d == local
        ));
        assert!(scan_user_stamp(&home).is_some());
        assert_eq!(note.category, "shipping");
        assert_eq!(note.text, p.text);
        assert!(!home.projects_dir().exists());
    }
}
