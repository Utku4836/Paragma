//! The opted-in device replica. CLI startup pays only a cheap local marker
//! lookup; network and directory work happen outside ordinary commands.
use super::{
    auth::read_credential,
    rpc::{decode_user, encode_user},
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
    collections::BTreeMap,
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
    /// Catch up now; automatic catch-up does not require this command.
    Now,
    /// Remove only this device's connection, not notes or provider state.
    Disconnect,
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
}

#[derive(Deserialize, Serialize)]
struct Seen {
    revision: i64,
    digest: String,
    conflict: bool,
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
    unavailable: bool,
}

const CHECK_AFTER: Duration = Duration::from_secs(8);
const RETRY_AFTER: Duration = Duration::from_secs(18);
const RECONCILE_AFTER: i64 = 45;
const MAX_CATCHUP_PAGES: usize = 24;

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
        Some(Action::Now) => {
            worker(home, true)?;
            show(home)
        }
        Some(Action::Disconnect) => {
            let _lock = lock(home, true)?.context("remote sync is still running; try again shortly")?;
            match fs::remove_file(link_path(home)) {
                Ok(()) => println!("Disconnected this device. Local notes and the provider copy were kept."),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    println!("No remote memory connection on this device.")
                }
                Err(e) => return Err(e.into()),
            }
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
            ensure!(!link_path(home).exists(), "disconnect this device explicitly before changing the destination");
            let mut link = Link { endpoint, token_file, project: None, user_binding: None, fixture };
            if let Some(local) = project {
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
                let response = server(&link, json!({"action":"head","user":true}))?;
                link.user_binding = Some(
                    response["binding_id"]
                        .as_u64()
                        .filter(|id| *id > 0)
                        .context("owner-only sync is not separately approved")?,
                );
            }
            // Old cursors cannot silently carry forward into a different binding.
            save(&journal_path(home), &Journal::default())?;
            save(&status_path(home), &Status::default())?;
            save(&link_path(home), &link)?;
            let _ = fs::remove_file(stamp_path(home));
            drop(_lock);
            kick(home, true);
            show(home)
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
        println!("Provider unavailable. Local notes are unchanged and the device will retry while Paragma is open.");
    }
    if s.conflicts > 0 {
        println!(
            "{} conflicts retained locally. Inspect {} without deleting either version.",
            s.conflicts,
            root(home).join("conflicts").display()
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

pub fn scan_user_stamp(home: &Home) -> Option<SystemTime> {
    stamp(&root(home).join("user-received"))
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
    if !manual && status.unavailable && now().saturating_sub(status.tried) < RETRY_AFTER.as_secs() as i64 {
        return Ok(());
    }
    status.tried = now();
    let mut j: Journal = load(&journal_path(home), 12 * 1024 * 1024)?.unwrap_or_default();
    if manual {
        j.project.last_scan = 0;
        j.user.last_scan = 0;
    }
    let mut pulled = 0;
    let mut pushed = 0;
    let mut diagnostics = Vec::new();
    if let Some(p) = &fresh.project {
        match check_legacy(home, &p.local)
            .and_then(|()| home.project(&p.local).context("linked project not found"))
            .and_then(|project| cycle(home, &fresh, Resource::Project(project), p.binding, &mut j.project))
        {
            Ok((i, o)) => {
                pulled += i;
                pushed += o;
            }
            Err(e) => diagnostics.push(e),
        }
    }
    if let Some(id) = fresh.user_binding {
        match cycle(home, &fresh, Resource::User, id, &mut j.user) {
            Ok((i, o)) => {
                pulled += i;
                pushed += o;
                if i > 0 {
                    files::write_private_atomic(&root(home).join("user-received"), &now().to_be_bytes())?;
                }
            }
            Err(e) => diagnostics.push(e),
        }
    }
    save(&journal_path(home), &j)?;
    status.received = pulled;
    status.sent = pushed;
    status.conflicts = j.project.seen.values().chain(j.user.seen.values()).filter(|v| v.conflict).count();
    status.unavailable = !diagnostics.is_empty();
    if !status.unavailable {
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
    Project(BTreeMap<String, Stamp>),
    User(BTreeMap<String, String>),
}

fn cycle(home: &Home, link: &Link, resource: Resource, binding: u64, lane: &mut Lane) -> Result<(usize, usize)> {
    let user = resource.user();
    let head = server(link, json!({"action":"head","user":user}))?;
    ensure!(
        head["binding_id"].as_u64() == Some(binding),
        "the selected binding changed; re-enroll the device explicitly"
    );
    let newest = head["revision"].as_i64().context("unknown remote revision")?;
    ensure!(newest >= lane.cursor, "remote revision went backward; inspect the history before reconnecting");
    let mut pulled = 0;
    let mut pushed = 0;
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
                && page.records.last().is_some_and(|r| r.revision == page.through)
                && page.records.len() <= 8,
            "provider did not return a complete increasing change page"
        );
        for item in page.records {
            item.verify()?;
            ensure!(item.revision > lane.cursor, "out-of-order revision in provider page");
            let known = lane.seen.get(&item.path).filter(|known| !known.conflict).map(|v| v.digest.as_str());
            let outcome = apply(home, &resource, &item, known)?;
            let conflict = outcome == Applied::Conflict;
            match outcome {
                Applied::Wrote => pulled += 1,
                Applied::Same => (),
                Applied::Conflict => keep_conflict(home, user, &item)?,
            }
            lane.seen.insert(item.path.clone(), Seen { revision: item.revision, digest: item.digest, conflict });
            lane.cursor = item.revision;
        }
        if !page.more {
            break;
        }
    }
    // The steady TUI poll only checks the provider's head. Walk eligible
    // local files after a known local edit, initial enrollment, or bounded
    // reconciliation to catch a disabled/dropped filesystem notification.
    let dirty = stamp(&dirty_path(home))
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |t| t.as_secs() as i64);
    let scan_at = now();
    if lane.last_scan > dirty && scan_at.saturating_sub(lane.last_scan) < RECONCILE_AFTER {
        return Ok((pulled, pushed));
    }
    let snapshots = resource.snapshots(home)?;
    let paths: Vec<String> = match &snapshots {
        Snapshots::Project(stamps) => {
            stamps.iter().filter(|(p, s)| lane.scanned.get(*p) != Some(*s)).map(|(p, _)| p.clone()).collect()
        }
        Snapshots::User(notes) => notes
            .iter()
            .filter(|(p, b)| !lane.seen.get(*p).is_some_and(|v| v.conflict || v.digest == files::digest(b.as_bytes())))
            .map(|(p, _)| p.clone())
            .collect(),
    };
    let backlog = paths.len() > 160;
    for path in paths.into_iter().take(160) {
        let local = match &snapshots {
            Snapshots::Project(_) => match &resource {
                Resource::Project(project) => stable_project(project, &path)?,
                _ => None,
            },
            Snapshots::User(notes) => notes.get(&path).cloned(),
        };
        let Some(body) = local else { continue };
        let digest = files::digest(body.as_bytes());
        let known = lane.seen.get(&path);
        if !known.is_some_and(|v| v.conflict || v.digest == digest) {
            let expected = known.map_or(0, |v| v.revision);
            let operation = files::digest(format!("replica-v1\0{binding}\0{expected}\0{path}\0{digest}").as_bytes());
            let mutation = Mutation { operation, path: path.clone(), expected_revision: expected, markdown: body };
            if mutation.validate().is_err() {
                continue;
            }
            match serde_json::from_value::<Put>(server(
                link,
                json!({"action":"put","user":user,"binding_id":binding,"mutation":mutation}),
            )?)? {
                Put::Written { revision, digest: ack } => {
                    ensure!(revision > expected && ack == digest, "remote write acknowledgement did not match");
                    lane.seen.insert(path.clone(), Seen { revision, digest, conflict: false });
                    pushed += 1;
                }
                Put::Conflict { .. } => continue,
            }
        }
        if let Snapshots::Project(stamps) = &snapshots
            && let Some(s) = stamps.get(&path)
        {
            lane.scanned.insert(path, s.clone());
        }
    }
    if !backlog {
        lane.last_scan = scan_at;
    }
    Ok((pulled, pushed))
}

fn project_files(project: &Project) -> Result<BTreeMap<String, Stamp>> {
    let mut out = BTreeMap::new();
    let boundary = ProjectBoundary::for_project(&project.dir);
    fn visit(
        dir: &Path,
        rel: &str,
        out: &mut BTreeMap<String, Stamp>,
        boundary: Option<&ProjectBoundary>,
        depth: u8,
    ) -> Result<()> {
        ensure!(depth <= 9 && out.len() <= 8_000, "local scope exceeds replica scan limits");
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
                && path_key(&rel).is_ok()
                && m.len() <= MAX_NOTE_BYTES as u64
                && !boundary.is_some_and(|b| b.excludes_with_metadata(&p, &m))
            {
                out.insert(rel, inspect(&m)?);
            }
        }
        Ok(())
    }
    ensure!(
        project.dir.symlink_metadata()?.is_dir() && not_link(&project.dir.symlink_metadata()?),
        "project memory must be a real directory"
    );
    visit(&project.dir, "", &mut out, boundary.as_ref(), 0)?;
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
    ensure!(
        project.dir.symlink_metadata()?.is_dir() && not_link(&project.dir.symlink_metadata()?),
        "project memory must be a real directory"
    );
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

fn stable_project(project: &Project, path: &str) -> Result<Option<String>> {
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
    Ok(Some(text))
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

fn user_id(path: &str) -> Result<u64> {
    let id = path
        .strip_prefix("notes/p")
        .and_then(|s| s.strip_suffix(".md"))
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .context("invalid owner note path")?;
    ensure!(path == format!("notes/p{id}.md"), "invalid owner note ID spelling");
    Ok(id)
}

fn local_digest(home: &Home, resource: &Resource, path: &str) -> Result<Option<String>> {
    let text = match resource {
        Resource::Project(p) => stable_project(p, path)?,
        Resource::User => {
            let id = user_id(path)?;
            Personal::load(home)?.records.iter().find(|p| p.id == id).map(encode_user).transpose()?
        }
    };
    Ok(text.as_ref().map(|s| files::digest(s.as_bytes())))
}

#[derive(PartialEq, Eq)]
enum Applied {
    Wrote,
    Same,
    Conflict,
}
fn apply(home: &Home, resource: &Resource, note: &Record, previous: Option<&str>) -> Result<Applied> {
    match resource {
        Resource::Project(p) => {
            let _held = WriteLock::take(&p.meta_dir())?;
            let actual = local_digest(home, resource, &note.path)?;
            if actual.as_deref() == Some(&note.digest) {
                return Ok(Applied::Same);
            }
            if actual.as_deref() != previous {
                return Ok(Applied::Conflict);
            }
            let dest = inside(p, &note.path, true)?.context("note has no destination")?;
            // Write raw canonical Markdown, then reindex just this record.
            files::write_private_durable(&dest, note.markdown.as_bytes())?;
            Index::open(p)?.refresh(p, &note.path)?;
            Ok(Applied::Wrote)
        }
        Resource::User => {
            let incoming = decode_user(&note.markdown)?;
            ensure!(incoming.id == user_id(&note.path)?, "owner note ID does not match");
            Personal::change(home, |memory| {
                let before = memory
                    .records
                    .iter()
                    .find(|p| p.id == incoming.id)
                    .map(encode_user)
                    .transpose()?
                    .map(|s| files::digest(s.as_bytes()));
                if before.as_deref() == Some(&note.digest) {
                    return Ok(Applied::Same);
                }
                if before.as_deref() != previous {
                    return Ok(Applied::Conflict);
                }
                memory.adopt_synced(incoming)?;
                Ok(Applied::Wrote)
            })
        }
    }
}

fn keep_conflict(home: &Home, user: bool, note: &Record) -> Result<()> {
    let dir = root(home).join("conflicts").join(if user { "user" } else { "project" });
    let identity = files::digest(format!("{}\0{}\0{}", note.path, note.revision, note.digest).as_bytes());
    save(&dir.join(format!("{identity}.json")), note)
}
