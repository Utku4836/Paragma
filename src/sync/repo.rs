//! pg's own clone of the memory's repository, and one sync through it:
//! the projects copied in and committed, what other computers sent merged
//! and copied back out, then pushed.

use super::guard::{self, Removals};
use super::{Config, MARKER, checkout, format};
use crate::project::Home;
use crate::project::files::{WriteLock, write_atomic};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// What a sync did.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Files sent: changed here since the last sync.
    pub sent: usize,
    /// Files brought in: changed on other computers.
    pub got: usize,
    pub conflicts: Vec<String>,
    /// Records of this computer that got another number, as the other one
    /// had given theirs to a record of its own: "shop: d4 is now d6".
    pub renumbered: Vec<String>,
    /// The memory moved: the marker's `moved_to` (JSON).
    pub moved_to: Option<String>,
    /// The newest pg that keeps this memory, on any computer.
    pub pg: String,
}

impl Outcome {
    pub fn said(&self) -> String {
        let did = match (self.sent, self.got) {
            (0, 0) => "nothing new".to_string(),
            (s, 0) => format!("sent {}", changes(s)),
            (0, g) => format!("brought in {}", changes(g)),
            (s, g) => format!("sent {}, brought in {}", changes(s), changes(g)),
        };
        if self.renumbered.is_empty() {
            return did;
        }
        format!("{did}; another computer had used the same numbers, so in {}", self.renumbered.join(", "))
    }
}

fn changes(n: usize) -> String {
    if n == 1 { "1 change".into() } else { format!("{n} changes") }
}

/// In the clone's .git while it is being made: one left half made (its
/// first fetch failed) is made again, never used.
const SETUP: &str = "paragma-setup";
/// In the clone's .git until its files and this computer's were joined
/// once. A new clone says nothing about what was removed here: what only
/// the repository has is brought in, never taken out of it.
const JOIN: &str = "paragma-join";
/// The commit before a merge, kept until what the merge brought is in the
/// projects. A sync cut short between the two starts again from it: the
/// projects do not have the other computers' changes yet, and copying them
/// over the merged clone would undo those.
const BEFORE: &str = "refs/paragma/before";
/// A git lock older than this (seconds) was left by a git that died: the
/// sync lock is held, no other git of pg's works in the clone.
const STALE_LOCK: u64 = 60;
/// In the clone's .git: the big files whose copy in the clone was made to
/// share its bytes on the disk with the project's, each with its fingerprint.
const SHARED: &str = "paragma-shared";
/// A file of this size or more is copied so that the disk holds it once.
const BIG: usize = 1 << 20;
/// Pushes tried while other computers push too.
const PUSHES: usize = 3;

/// Where pg keeps the clone, and what it mirrors.
pub struct Mirror<'a> {
    home: &'a Home,
    config: &'a Config,
    dir: PathBuf,
    /// Whether the .env files go: one setting for every computer, kept in
    /// the marker; the one changed last counts.
    env: std::cell::Cell<bool>,
    /// GitHub's program, when it signs in: the one of this computer, whatever
    /// path the settings name (they are in memory, and it is run).
    gh: Option<PathBuf>,
    /// What the owner said about files gone from one side.
    removals: Removals,
    /// Key files gone here that stay in the repository (sync/guard.rs).
    stay: RefCell<BTreeSet<String>>,
}

/// A folder only its owner may look into (it holds copies of private notes),
/// with those on the way to it.
fn private_dir(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    crate::sync::fsx::create_dir_all(dir.parent().context("a folder to make it in")?)?;
    crate::safe::create_private_dir(dir).with_context(|| format!("make the folder {}", dir.display()))
}

/// A file's bytes as one number: whether it changed.
pub(crate) fn fingerprint(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

impl<'a> Mirror<'a> {
    /// The clone, made when it is not there yet (or is of another remote).
    pub fn new(home: &'a Home, config: &'a Config) -> Result<Mirror<'a>> {
        Mirror::at(home, config, checkout(home))
    }

    /// A clone in another folder (the place the memory leaves, while the
    /// new one is pg's usual clone).
    pub fn at(home: &'a Home, config: &'a Config, dir: PathBuf) -> Result<Mirror<'a>> {
        let m = Mirror {
            home,
            config,
            dir,
            env: std::cell::Cell::new(config.env && !config.public),
            gh: Some(&config.gh).filter(|gh| !gh.is_empty()).and_then(|_| super::github::gh_path()),
            removals: Removals::default(),
            stay: Default::default(),
        };
        m.move_out()?;
        let ours = m.dir.join(".git").is_dir()
            && !m.pending(SETUP).exists()
            && m.git(&["config", "--get", "remote.origin.url"]).map(|u| u.trim() == config.remote).unwrap_or(false)
            && m.git(&["symbolic-ref", "-q", "HEAD"])
                .is_ok_and(|b| b.trim() == format!("refs/heads/{}", config.branch));
        if !ours {
            super::remove_clone(&m.dir)?;
            m.setup()?;
        }
        m.identity()?;
        Ok(m)
    }

    /// With what the owner said about files gone from one side.
    pub fn removing(mut self, removals: Removals) -> Mirror<'a> {
        self.removals = removals;
        self
    }

    /// The folder in the clone that holds the projects.
    fn root(&self) -> PathBuf {
        if self.config.prefix.is_empty() { self.dir.clone() } else { self.dir.join(&self.config.prefix) }
    }

    /// A file in the clone's .git that says what is not finished.
    fn pending(&self, what: &str) -> PathBuf {
        self.dir.join(".git").join(what)
    }

    /// The clone an earlier pg kept in memory comes to its place. Its files
    /// are taken; its settings and hooks are written anew, as git would run
    /// what they name.
    fn move_out(&self) -> Result<()> {
        let old = super::checkout_in_memory(self.home);
        if !old.exists() || self.dir != checkout(self.home) {
            return Ok(());
        }
        if self.dir.exists() {
            return super::remove_clone(&old);
        }
        private_dir(self.dir.parent().context("a folder for the clone")?)?;
        // (on another disk: made anew, and joined)
        if !old.join(".git").is_dir() || crate::safe::rename(&old, &self.dir).is_err() {
            return super::remove_clone(&old);
        }
        for own in ["config", "config.worktree", "commondir"] {
            crate::sync::fsx::remove_gone(self.pending(own))?;
        }
        let hooks = self.pending("hooks");
        if hooks.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            crate::safe::remove_tree(&hooks)?;
        } else {
            crate::sync::fsx::remove_gone(hooks)?;
        }
        self.configure()
    }

    fn setup(&self) -> Result<()> {
        private_dir(self.dir.parent().context("a folder for the clone")?)?;
        crate::sync::fsx::create_dir_all(&self.dir)?;
        let c = self.config;
        self.git(&["init", "-q"])?;
        crate::sync::fsx::write(self.pending(SETUP), "")?;
        self.configure()?;
        if self.fetch()? {
            self.git(&["checkout", "-q", "-B", &c.branch, &format!("origin/{}", c.branch)])?;
        } else {
            self.git(&["checkout", "-q", "--orphan", &c.branch])?;
        }
        crate::safe::rename(&self.pending(SETUP), &self.pending(JOIN)).context("finish pg's clone")?;
        Ok(())
    }

    /// The clone's settings.
    fn configure(&self) -> Result<()> {
        let c = self.config;
        self.git(&["init", "-q"])?;
        for (k, v) in [
            // the files are copied byte for byte: git changes nothing in them
            ("core.autocrlf", "false"),
            ("core.safecrlf", "false"),
            ("core.longpaths", "true"),
            ("core.quotepath", "off"),
        ] {
            self.git(&["config", k, v])?;
        }
        self.git(&["remote", "add", "origin", &c.remote])?;
        // a repository that holds other things: only the memory's folder is
        // fetched and checked out
        let partial = !c.prefix.is_empty() && c.branch != super::BRANCH;
        if partial {
            if c.remote.starts_with("https://") {
                self.git(&["config", "remote.origin.promisor", "true"])?;
                self.git(&["config", "remote.origin.partialclonefilter", "blob:none"])?;
            }
            self.git(&["sparse-checkout", "set", "--no-cone", &format!("/{}/", c.prefix)])?;
        }
        self.attributes()
    }

    /// What two computers changed in one file, pg joins (join.rs), not git.
    fn attributes(&self) -> Result<()> {
        const OURS: &str = "*.md -merge\n*.txt -merge\n*.env -merge\n";
        let info = self.dir.join(".git/info");
        crate::sync::fsx::create_dir_all(&info)?;
        let file = info.join("attributes");
        if super::fsx::read_optional(&file)?.as_deref() != Some(OURS.as_bytes()) {
            crate::sync::fsx::write(file, OURS)?;
        }
        Ok(())
    }

    /// What a sync that was cut short left behind: a git lock nobody
    /// holds, a merge whose changes did not all reach the projects.
    fn recover(&self) -> Result<()> {
        let lock = self.pending("index.lock");
        let old = std::fs::metadata(&lock)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_secs() >= STALE_LOCK));
        if old {
            crate::sync::fsx::remove_gone(&lock)?;
        }
        if self.pending("MERGE_HEAD").exists() {
            let _ = self.git(&["merge", "--abort"]);
        }
        if let Ok(before) = self.git(&["rev-parse", "-q", "--verify", BEFORE]) {
            // never pushed: the ref is taken out before the push
            self.git(&["reset", "-q", "--hard", before.trim()])?;
            self.git(&["update-ref", "-d", BEFORE])?;
        }
        Ok(())
    }

    /// Who commits, kept in the clone itself: the user's own git identity
    /// may be set or removed later, a commit must not fail on it.
    fn identity(&self) -> Result<()> {
        let local =
            |k: &str| self.git(&["config", "--local", k]).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if local("user.email").is_some() && local("user.name").is_some() {
            return Ok(());
        }
        let any = |k: &str| self.git(&["config", k]).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let c = self.config;
        let name = any("user.name")
            .unwrap_or_else(|| if c.account.is_empty() { "Paragma".to_string() } else { c.account.clone() });
        let email = any("user.email").unwrap_or_else(|| {
            if c.account.is_empty() {
                "paragma@localhost".to_string()
            } else {
                format!("{}@users.noreply.github.com", c.account)
            }
        });
        self.git(&["config", "--local", "user.name", &name])?;
        self.git(&["config", "--local", "user.email", &email])?;
        Ok(())
    }

    /// Runs git in the clone, signing in without asking anyone.
    pub fn git(&self, args: &[&str]) -> Result<String> {
        let out = self.git_output(args)?;
        if !out.status.success() {
            bail!("git {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn git_output(&self, args: &[&str]) -> Result<std::process::Output> {
        let mut c = Command::new("git");
        // nothing but git itself runs: no hook, no file watcher
        c.args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"]);
        if let Some(gh) = &self.gh {
            let helper =
                format!("credential.helper=!'{}' auth git-credential", gh.display().to_string().replace('\\', "/"));
            c.args(["-c", "credential.helper=", "-c", &helper]);
        }
        c.args(args)
            .current_dir(&self.dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_OPTIONAL_LOCKS", "0")
            // git's messages are read below ("couldn't find remote ref", "rejected"): keep them English
            .env("LC_ALL", "C")
            .env_remove("LANGUAGE")
            .stdin(std::process::Stdio::null());
        c.output().context("run git (is it installed?)")
    }

    /// Fetches the memory's branch; false when the remote has none yet.
    fn fetch(&self) -> Result<bool> {
        let c = self.config;
        let refspec = format!("+refs/heads/{0}:refs/remotes/origin/{0}", c.branch);
        let partial = !c.prefix.is_empty() && c.branch != super::BRANCH && c.remote.starts_with("https://");
        let mut args = vec!["fetch", "-q", "--no-tags"];
        if partial {
            args.push("--filter=blob:none");
        }
        args.extend(["origin", refspec.as_str()]);
        let out = self.git_output(&args)?;
        if out.status.success() {
            return Ok(true);
        }
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("couldn't find remote ref") || err.contains("could not find remote ref") {
            return Ok(false);
        }
        bail!("git fetch: {}", err.trim())
    }

    fn head(&self) -> Option<String> {
        self.git(&["rev-parse", "-q", "--verify", "HEAD"]).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    /// Whether the repository already holds a Paragma memory.
    pub fn has_memory(&self) -> bool {
        self.root().join(MARKER).exists()
    }

    /// With a Paragma/ folder: whether the repository is a memory's own
    /// already (the marker at its root), where a folder would look like a
    /// project.
    pub fn memory_at_root(&self) -> bool {
        !self.config.prefix.is_empty()
            && self.git(&["cat-file", "-e", &format!("origin/{}:{MARKER}", self.config.branch)]).is_ok()
    }

    /// The files of the projects that go, by their path under projects/.
    fn local_files(&self) -> Result<Vec<String>> {
        let held = self.held();
        let mut out = Vec::new();
        walk(&self.home.projects_dir(), "", &mut out, &|rel, is_dir| {
            kept(rel, is_dir, self.env.get()) && (is_dir || !held.contains(rel)) && self.config.goes(rel)
        })?;
        Ok(out)
    }

    /// The files kept with notes that stay on this computer: all of them
    /// when they are not sent, else those over the size limit. Neither sent
    /// nor taken out of the repository: another computer's copy stays.
    fn held(&self) -> std::collections::HashSet<String> {
        let send = self.config.attachments && !self.config.public;
        let most = self.config.attach_mb * 1024 * 1024;
        crate::project::attach::all(&self.home.projects_dir())
            .into_iter()
            .filter(|(_, size)| !send || *size > most)
            .map(|(rel, _)| rel)
            .collect()
    }

    /// The files in the clone's memory folder, by the same paths.
    fn clone_files(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let root = self.root();
        if root.is_dir() {
            walk(&root, "", &mut out, &|rel, is_dir| {
                rel != ".git" && rel != MARKER && kept(rel, is_dir, true) && self.config.goes(rel)
            })?;
        }
        Ok(out)
    }

    /// Copies the projects into the clone, removing there what is gone here.
    /// A key file that lost its keys here stays there as it was.
    fn copy_in(&self) -> Result<()> {
        let projects = self.home.projects_dir();
        let root = self.root();
        let mut seen = std::collections::HashSet::new();
        let was_shared = std::fs::read_to_string(self.pending(SHARED)).unwrap_or_default();
        let mut shared = String::new();
        let local = self.local_files()?;
        let stay = self.keys_staying(&self.files_at("HEAD")?, &local)?;
        let kept_here = guard::Kept::load(self.home).here;
        let total = local.len();
        for (i, rel) in local.into_iter().enumerate() {
            super::progress::set(self.home, "copying", i + 1, total);
            // (taken out since it was listed: gone)
            let Some(bytes) = super::fsx::read_optional(projects.join(&rel))? else { continue };
            seen.insert(rel.clone());
            // a key file another computer took out is not sent until it changes
            if stay.contains(&rel) || kept_here.get(&rel) == Some(&fingerprint(&bytes)) {
                continue;
            }
            let to = root.join(&rel);
            let line = (bytes.len() >= BIG).then(|| format!("{:016x} {rel}", fingerprint(&bytes)));
            let same = super::fsx::read_optional(&to)?.as_deref() == Some(bytes.as_slice());
            if !same || line.as_ref().is_some_and(|l| !was_shared.lines().any(|w| w == l)) {
                if let Some(d) = to.parent() {
                    crate::sync::fsx::create_dir_all(d)?;
                }
                let copied = line.is_some()
                    && super::fsx::share(&projects.join(&rel), &to, &self.pending("paragma-copy"), &bytes);
                if !copied && !same {
                    crate::sync::fsx::write(&to, &bytes)?;
                }
            }
            if let Some(l) = line {
                shared += &format!("{l}\n");
            }
        }
        if shared != was_shared {
            crate::sync::fsx::write(self.pending(SHARED), &shared)?;
        }
        let held = self.held();
        for rel in self.clone_files()? {
            if !seen.contains(&rel) && !held.contains(&rel) && !stay.contains(&rel) {
                crate::sync::fsx::remove_file(root.join(&rel))?;
                remove_empty_dirs(&root, &rel);
            }
        }
        // (a sync cut short may have taken one out of the clone's folder)
        for rel in &stay {
            let to = root.join(rel);
            if !to.exists()
                && let Some(bytes) = self.held_at(&self.spec("HEAD", rel))?
            {
                crate::sync::fsx::create_dir_all(to.parent().context("a file's folder")?)?;
                crate::sync::fsx::write(&to, bytes)?;
            }
        }
        self.stay.replace(stay);
        Ok(())
    }

    /// A file of the memory in a commit, as git names it.
    fn spec(&self, commit: &str, rel: &str) -> String {
        match self.config.prefix.as_str() {
            "" => format!("{commit}:{rel}"),
            p => format!("{commit}:{p}/{rel}"),
        }
    }

    /// The memory's files as a commit has them, by their path under
    /// projects/.
    fn files_at(&self, commit: &str) -> Result<Vec<String>> {
        if self.git(&["rev-parse", "-q", "--verify", commit]).is_err() {
            return Ok(Vec::new());
        }
        let list = self.git(&["ls-tree", "-r", "-z", "--name-only", commit])?;
        Ok(list
            .split('\0')
            .filter_map(|l| match self.config.prefix.as_str() {
                "" => Some(l),
                p => l.strip_prefix(p)?.strip_prefix('/'),
            })
            .filter(|rel| {
                !rel.is_empty()
                    && *rel != MARKER
                    && !rel.split('/').any(device_dir)
                    && kept(rel, false, self.env.get())
                    && self.config.goes(rel)
            })
            .map(str::to_string)
            .collect())
    }

    /// The key files of the last commit that lost their keys here: gone or
    /// emptied, and not moved to another key file.
    fn keys_staying(&self, was: &[String], local: &[String]) -> Result<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        if !self.env.get() || self.removals == Removals::Take {
            return Ok(out);
        }
        let projects = self.home.projects_dir();
        let root = self.root();
        let here: HashSet<&String> = local.iter().collect();
        let known: HashSet<&String> = was.iter().collect();
        let mut came = Vec::new();
        for rel in local.iter().filter(|r| is_env(r) && !known.contains(r)) {
            came.extend(super::fsx::read_optional(projects.join(rel))?);
        }
        for rel in was.iter().filter(|r| is_env(r)) {
            let now = match here.contains(rel) {
                true => super::fsx::read_optional(projects.join(rel))?,
                false => None,
            };
            // (as it was copied in: nothing to ask git)
            if now.is_some() && now == super::fsx::read_optional(root.join(rel))? {
                continue;
            }
            let Some(old) = self.held_at(&self.spec("HEAD", rel))? else { continue };
            if now.as_deref() != Some(old.as_slice())
                && guard::drops_keys(&old, now.as_deref())
                && !guard::moved(&old, &mut came)
            {
                out.insert(rel.clone());
            }
        }
        Ok(out)
    }

    /// Stops before the files gone here since the last commit are taken out
    /// of the repository, when they are most of the memory. With `Back` they
    /// are copied back.
    fn gone_here(&self) -> Result<()> {
        if self.removals == Removals::Take {
            return Ok(());
        }
        let was = self.files_at("HEAD")?;
        let local = self.local_files()?;
        let here: HashSet<&String> = local.iter().collect();
        let held = self.held();
        let stay = self.keys_staying(&was, &local)?;
        let gone: Vec<String> =
            was.iter().filter(|r| !here.contains(r) && !held.contains(*r) && !stay.contains(*r)).cloned().collect();
        let known: HashSet<&String> = was.iter().collect();
        let came: Vec<&String> = local.iter().filter(|r| !known.contains(r)).collect();
        if self.removals == Removals::Ask {
            guard::check(was.len(), &gone, came.len(), "this computer")?;
            return Ok(());
        }
        // (one that moved is not gone: its bytes are under another name)
        let projects = self.home.projects_dir();
        let mut moved = HashSet::new();
        for rel in came {
            moved.extend(super::fsx::read_optional(projects.join(rel))?.map(|b| fingerprint(&b)));
        }
        for rel in gone.iter().chain(&stay) {
            let Some(bytes) = self.held_at(&self.spec("HEAD", rel))? else { continue };
            // (a key file left here without its keys gets them back too)
            if stay.contains(rel) || !moved.contains(&fingerprint(&bytes)) {
                write_atomic(&projects.join(rel), &bytes)?;
            }
        }
        Ok(())
    }

    /// Commits what is staged and changed; how many files.
    fn commit(&self, message: &str) -> Result<usize> {
        let path = if self.config.prefix.is_empty() { ".".to_string() } else { self.config.prefix.clone() };
        // forced: a .gitignore inside the memory (a project's own) never
        // keeps one of its files out
        self.git(&[
            "add",
            "-A",
            "-f",
            "--",
            &path,
            ":(exclude,icase,glob)**/.pg-files/**",
            ":(exclude,icase,glob)**/.pg-files",
        ])?;
        let names = self.git(&["diff", "--cached", "--name-only", "--no-renames", "-z"])?;
        if names.split('\0').any(super::managed_area) {
            bail!("a reserved managed-file path was staged outside the ordinary sync; no commit was made");
        }
        let n = names.split('\0').filter(|l| !l.is_empty() && !l.ends_with(MARKER)).count();
        if names.is_empty() {
            return Ok(0);
        }
        self.git(&["commit", "-q", "-m", message])?;
        Ok(n)
    }

    /// Writes the marker: the memory is here, and how.
    fn mark(&self, moved_to: Option<Value>) -> Result<()> {
        let was = self.marker();
        // (never older than what the marker says: `settle_env` may have
        // taken that over after this config was read)
        let at = was.as_ref().and_then(|m| m["env_at"].as_i64()).unwrap_or(0).max(self.config.env_at);
        let text = format::marker_text(was.as_ref(), &self.config.id, self.env.get(), at, moved_to)?;
        let root = self.root();
        crate::sync::fsx::create_dir_all(&root)?;
        crate::sync::fsx::write(root.join(MARKER), text)
    }

    /// The memory fetched last is kept in a way this pg knows.
    fn check_fetched(&self) -> Result<()> {
        let path = match self.config.prefix.as_str() {
            "" => MARKER.to_string(),
            prefix => format!("{prefix}/{MARKER}"),
        };
        let bytes = self.held_at(&format!("origin/{}:{path}", self.config.branch))?;
        match bytes.and_then(|b| serde_json::from_slice(&b).ok()) {
            Some(marker) => format::check_marker(&marker),
            None => Ok(()),
        }
    }

    pub fn marker(&self) -> Option<Value> {
        serde_json::from_str(&std::fs::read_to_string(self.root().join(MARKER)).ok()?).ok()
    }

    /// The .env setting: the marker's when it was changed later than this
    /// computer's (kept here too), else this computer's (into the marker).
    fn settle_env(&self) -> Result<()> {
        let Some(m) = self.marker() else { return Ok(()) };
        format::check_marker(&m)?;
        let (theirs, at) = (m["env"].as_bool().unwrap_or(false), m["env_at"].as_i64().unwrap_or(0));
        if at > self.config.env_at {
            let env = theirs && !self.config.public;
            self.env.set(env);
            let mut c = self.config.clone();
            c.env = env;
            c.env_at = at;
            c.save(self.home)?;
        } else if theirs != self.env.get() || at < self.config.env_at {
            let moved = m.get("moved_to").cloned().filter(|v| !v.is_null());
            self.mark(moved)?;
        }
        Ok(())
    }

    /// One sync: send, bring in, push.
    pub fn sync(&self) -> Result<Outcome> {
        self.recover()?;
        self.attributes()?;
        // a clone just made (the memory moved, or the clone was lost), or no
        // projects folder at all: a file missing here was not removed here
        if self.has_memory() && (self.pending(JOIN).exists() || !self.home.projects_dir().is_dir()) {
            if let Some(to) = self.moved_to() {
                return Ok(Outcome { moved_to: Some(to), ..Outcome::default() });
            }
            return self.restore();
        }
        let mut out = Outcome::default();
        let host = host();
        if !self.has_memory() {
            self.mark(None)?;
        }
        self.settle_env()?;
        if let Some(m) = self.marker().filter(format::behind) {
            self.mark(m.get("moved_to").cloned().filter(|v| !v.is_null()))?;
        }
        self.rejoin()?;
        if self.removals == Removals::Back {
            // (kept here by an earlier sync: they go back too)
            let mut keys = guard::Kept::load(self.home);
            if !keys.here.is_empty() {
                keys.here.clear();
                keys.save(self.home)?;
            }
        }
        self.gone_here()?;
        self.copy_in()?;
        out.sent = self.commit(&format!("Paragma: {host}"))?;
        if self.fetch()? {
            self.take_in(&mut out)?;
        }
        if out.moved_to.is_none() {
            self.push(&mut out)?;
            crate::sync::fsx::remove_gone(self.pending(JOIN))?;
            guard::kept_there(self.home, self.stay.borrow().clone(), &self.config.place())?;
        }
        out.pg = format::newest(self.marker().as_ref());
        Ok(out)
    }

    /// Where the memory moved, when its marker says it did.
    fn moved_to(&self) -> Option<String> {
        self.marker()?.get("moved_to").filter(|m| !m.is_null()).map(|m| m.to_string())
    }

    /// What was fetched, merged and brought into the projects.
    fn take_in(&self, out: &mut Outcome) -> Result<()> {
        self.check_fetched()?;
        let theirs = format!("origin/{}", self.config.branch);
        let mut before = self.head();
        match before.clone() {
            Some(h) => {
                if self.git(&["rev-list", "--count", &format!("{h}..{theirs}")])?.trim() == "0" {
                    return Ok(());
                }
                self.make_room(&h, &theirs, out)?;
                before = self.head();
                self.git(&["update-ref", BEFORE, before.as_deref().unwrap_or(&h)])?;
                self.merge(&theirs, out)?;
            }
            None => {
                self.git(&["reset", "-q", "--hard", &theirs])?;
            }
        }
        if let Some(to) = self.moved_to() {
            // followed by the caller; this clone goes then. Should it stay
            // (the new place cannot be reached), `recover` undoes the merge
            out.moved_to = Some(to);
            return Ok(());
        }
        // turned on (or off) on another computer
        let had = self.env.get();
        self.settle_env()?;
        match self.copy_out(before.as_deref(), self.env.get() && !had) {
            Ok(n) => out.got += n,
            Err(e) => {
                if e.is::<guard::Stopped>() {
                    // as before the merge: nothing of it is here
                    self.recover()?;
                }
                return Err(e);
            }
        }
        if before.is_some() {
            self.git(&["update-ref", "-d", BEFORE])?;
        }
        if self.removals == Removals::Back {
            // what stayed here goes back to the repository
            self.copy_in()?;
            out.sent += self.commit(&format!("Paragma: {}", host()))?;
        }
        Ok(())
    }

    /// What changed between two commits: how (A, M, D) and which file.
    fn changes(&self, from: &str, to: &str) -> Result<Vec<(char, String)>> {
        let list = self.git(&["diff", "--name-status", "--no-renames", "-z", from, to])?;
        let mut parts = list.split('\0').filter(|s| !s.is_empty());
        let mut out = Vec::new();
        while let (Some(how), Some(path)) = (parts.next(), parts.next()) {
            out.push((how.chars().next().unwrap_or('M'), path.to_string()));
        }
        Ok(out)
    }

    /// A file's text as git holds it.
    fn text_at(&self, commit: &str, path: &str) -> Result<Option<String>> {
        Ok(self.held_at(&format!("{commit}:{path}"))?.and_then(|b| String::from_utf8(b).ok()))
    }

    /// The notes among these, each with its id.
    fn ids_at<'p>(&self, commit: &str, paths: impl Iterator<Item = &'p String>) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for path in paths.filter(|p| p.ends_with(".md")) {
            if let Some(id) = self.text_at(commit, path)?.and_then(|t| super::ids::id_of(path, &t)) {
                out.push((self.of_memory(path), id));
            }
        }
        Ok(out)
    }

    /// A path of the clone as the memory's.
    fn of_memory(&self, path: &str) -> String {
        match self.config.prefix.as_str() {
            "" => path.to_string(),
            p => path.strip_prefix(&format!("{p}/")).unwrap_or(path).to_string(),
        }
    }

    /// Projects another computer renamed take their new name here too, with
    /// what was written under the old one meanwhile.
    fn follow_renames(&self, theirs: &str, there: &[(char, String)]) -> Result<bool> {
        let mut any = false;
        for (_, path) in there.iter().filter(|(how, p)| *how == 'A' && p.ends_with("/project.md")) {
            let rel = self.of_memory(path);
            let Some((name, "project.md")) = rel.split_once('/') else { continue };
            let text = self.text_at(theirs, path)?.unwrap_or_default();
            let gone = |old: &str| {
                let note = path.replacen(&rel, &format!("{old}/project.md"), 1);
                there.iter().any(|(how, p)| *how == 'D' && *p == note)
            };
            any |= super::ids::follow_rename(self.home, name, &text, gone)?.is_some();
        }
        if any {
            self.copy_in()?;
            self.commit(&format!("Paragma: {}", host()))?;
        }
        Ok(any)
    }

    /// Before the others' commits come in: this computer's new records
    /// leave the numbers the others gave meanwhile (ids.rs).
    fn make_room(&self, ours: &str, theirs: &str, out: &mut Outcome) -> Result<()> {
        let Ok(base) = self.git(&["merge-base", ours, theirs]) else { return Ok(()) };
        let base = base.trim();
        let there = self.changes(base, theirs)?;
        let renamed = self.follow_renames(theirs, &there)?;
        let now = self.head();
        let ours = now.as_deref().filter(|_| renamed).unwrap_or(ours);
        let here = self.changes(base, ours)?;
        let added = |all: &[(char, String)]| -> Vec<String> {
            all.iter().filter(|(how, _)| *how == 'A').map(|(_, p)| p.clone()).collect()
        };
        let new = self.ids_at(theirs, added(&there).iter())?;
        let both = |rel: &String| here.iter().any(|(how, p)| *how != 'D' && p == rel);
        let rules: Vec<String> = there
            .iter()
            .filter(|(how, p)| *how != 'D' && super::ids::is_rules(&self.of_memory(p)) && both(p))
            .map(|(_, p)| p.clone())
            .collect();
        if new.is_empty() && rules.is_empty() {
            return Ok(());
        }
        let gone: Vec<String> =
            here.iter().chain(&there).filter(|(how, _)| *how == 'D').map(|(_, p)| p.clone()).collect();
        let known: std::collections::HashSet<(String, String)> = self
            .ids_at(base, gone.iter())?
            .into_iter()
            .map(|(rel, id)| (rel.split('/').next().unwrap_or("").to_string(), id))
            .collect();
        // a note moved on both sides, each to a place of its own: one note,
        // in the place the others have it
        let projects = self.home.projects_dir();
        let mut moved = false;
        for (rel, id) in self.ids_at(ours, added(&here).iter())? {
            let project = rel.split('/').next().unwrap_or("");
            let Some((to, _)) = new.iter().find(|(r, x)| *x == id && *r != rel && r.split('/').next() == Some(project))
            else {
                continue;
            };
            if !known.contains(&(project.to_string(), id)) || projects.join(to).exists() {
                continue;
            }
            let _lock = WriteLock::take(&projects.join(project).join(".pg"))?;
            let Some(text) = super::fsx::read_optional(projects.join(&rel))? else { continue };
            write_atomic(&projects.join(to), &text)?;
            crate::sync::fsx::remove_gone(projects.join(&rel))?;
            remove_empty_dirs(&projects, &rel);
            moved = true;
        }
        let mut mine = Vec::new();
        for (how, path) in here.iter().filter(|(how, path)| *how != 'D' && path.ends_with(".md")) {
            let base = if *how == 'M' { self.text_at(base, path)? } else { None };
            mine.push(super::ids::Mine { rel: self.of_memory(path), base });
        }
        let mut said = super::ids::make_room(&self.home.projects_dir(), &mine, &new, &known)?;
        for path in rules {
            if let Some(text) = self.text_at(theirs, &path)? {
                said.extend(super::ids::make_room_for_rules(&projects, &mine, &self.of_memory(&path), &text)?);
            }
        }
        if moved || !said.is_empty() {
            self.copy_in()?;
            self.commit(&format!("Paragma: {}", host()))?;
            out.renumbered.extend(said);
        }
        Ok(())
    }

    /// Projects sent again after staying on this computer: the clone took
    /// in the other computers' changes to them meanwhile, this computer
    /// kept its own. Each file both have, joined (a note's lines of both
    /// kept; another file, this computer's); one only there, brought here.
    fn rejoin(&self) -> Result<()> {
        let c = self.config;
        if c.rejoin.is_empty() {
            return Ok(());
        }
        let ours = |rel: &str| c.rejoin.iter().any(|p| rel.split('/').next() == Some(p.as_str()));
        let mut all: std::collections::BTreeSet<String> = self.local_files()?.into_iter().filter(|r| ours(r)).collect();
        all.extend(self.clone_files()?.into_iter().filter(|r| ours(r) && kept(r, false, self.env.get())));
        let (projects, root) = (self.home.projects_dir(), self.root());
        for rel in all {
            let here = super::fsx::read_optional(projects.join(&rel))?;
            let there = super::fsx::read_optional(root.join(&rel))?;
            let joined = match (&here, &there) {
                (Some(h), Some(t)) if h != t => {
                    joined(&rel, None, h, t).map_or_else(|| h.clone(), |j| j.text.into_bytes())
                }
                (None, Some(t)) => t.clone(),
                _ => continue,
            };
            let project = rel.split('/').next().unwrap_or("");
            let meta = projects.join(project).join(".pg");
            crate::sync::fsx::create_dir_all(&meta)?;
            let _lock = WriteLock::take(&meta)?;
            write_atomic(&projects.join(&rel), &joined)?;
        }
        Ok(())
    }

    /// Merges the other computers' commits. A file both sides changed is
    /// joined by what it holds; one that cannot be is kept as it is here,
    /// theirs beside.
    fn merge(&self, theirs: &str, out: &mut Outcome) -> Result<()> {
        let ours = self.head().unwrap_or_default();
        let base = self.git(&["merge-base", &ours, theirs]).unwrap_or_default().trim().to_string();
        let run = self.git_output(&["merge", "-q", "--no-edit", "-m", "Paragma: merge", theirs])?;
        if !run.status.success() {
            self.settle_merge(&String::from_utf8_lossy(&run.stderr), out)?;
        }
        if base.is_empty() { Ok(()) } else { self.keep_changed(&base, &ours, theirs) }
    }

    fn settle_merge(&self, err: &str, out: &mut Outcome) -> Result<()> {
        let unmerged = self.git(&["diff", "--name-only", "--diff-filter=U", "-z"])?;
        if unmerged.is_empty() {
            bail!("git merge: {}", err.trim());
        }
        if unmerged.split('\0').any(super::managed_area) {
            let _ = self.git(&["merge", "--abort"]);
            bail!("an older peer has conflicting managed-file data; ordinary sync left it unchanged");
        }
        for path in unmerged.split('\0').filter(|l| !l.is_empty()) {
            let (ours, theirs) = (self.held_at(&format!(":2:{path}"))?, self.held_at(&format!(":3:{path}"))?);
            match (ours, theirs) {
                (Some(ours), Some(theirs)) if Path::new(path) == Path::new(&self.config.prefix).join(MARKER) => {
                    crate::sync::fsx::write(self.dir.join(path), format::join_markers(&ours, &theirs)?)?;
                    self.git(&["add", "-f", "--", path])?;
                }
                // keys emptied there are not lost here
                (Some(ours), Some(theirs)) if is_env(path) && guard::drops_keys(&ours, Some(&theirs)) => {
                    crate::sync::fsx::write(self.dir.join(path), &ours)?;
                    self.git(&["add", "-f", "--", path])?;
                }
                (Some(ours), Some(theirs)) => {
                    let was = self.held_at(&format!(":1:{path}"))?;
                    let j = joined(path, was.as_deref(), &ours, &theirs);
                    let text = j.as_ref().map_or(ours.as_slice(), |j| j.text.as_bytes());
                    crate::sync::fsx::write(self.dir.join(path), text)?;
                    self.git(&["add", "-f", "--", path])?;
                    if j.as_ref().is_none_or(|j| j.lost) {
                        let side = self.beside(path, &theirs)?;
                        self.git(&["add", "-f", "--", &side])?;
                        out.conflicts.push(side);
                    }
                    out.renumbered.extend(j.map(|j| said(&self.of_memory(path), &j.renumbered)).unwrap_or_default());
                }
                // removed there, changed here: the change stays
                (Some(_), None) => {
                    self.git(&["checkout", "-q", "--ours", "--", path])?;
                    self.git(&["add", "-f", "--", path])?;
                }
                // removed here, changed there: the change stays
                (None, Some(_)) => {
                    self.git(&["checkout", "-q", "--theirs", "--", path])?;
                    self.git(&["add", "-f", "--", path])?;
                }
                // moved to a name of its own on each side: this one is gone
                (None, None) => {
                    self.git(&["rm", "-q", "--cached", "--ignore-unmatch", "--", path])?;
                    crate::sync::fsx::remove_gone(self.dir.join(path))?;
                }
            }
        }
        self.git(&["commit", "-q", "--no-edit", "-m", "Paragma: merge"])?;
        Ok(())
    }

    /// A note one side archived while the other changed it: git takes the
    /// archive for its new name and puts the change there. The changed note
    /// stays where it was, the archive holds what was archived.
    fn keep_changed(&self, base: &str, ours: &str, theirs: &str) -> Result<()> {
        let (here, there) = (self.changes(base, ours)?, self.changes(base, theirs)?);
        let mut any = false;
        for ((changer, changed), (remover, removed)) in
            [((ours, &here), (theirs, &there)), ((theirs, &there), (ours, &here))]
        {
            for (_, path) in changed.iter().filter(|(how, p)| *how == 'M' && p.ends_with(".md")) {
                if !removed.iter().any(|(how, p)| *how == 'D' && p == path) || self.dir.join(path).exists() {
                    continue;
                }
                let name = path.rsplit('/').next().unwrap_or(path);
                let archived: Vec<&String> = removed
                    .iter()
                    .filter(|(how, p)| *how == 'A' && p.contains("/.archive/") && p.rsplit('/').next() == Some(name))
                    .map(|(_, p)| p)
                    .collect();
                let (Some(text), false) = (self.held_at(&format!("{changer}:{path}"))?, archived.is_empty()) else {
                    continue; // moved, not archived: the change went with it
                };
                let to = self.dir.join(path);
                if let Some(d) = to.parent() {
                    crate::sync::fsx::create_dir_all(d)?;
                }
                crate::sync::fsx::write(&to, text)?;
                for a in archived {
                    if let Some(was) = self.held_at(&format!("{remover}:{a}"))? {
                        crate::sync::fsx::write(self.dir.join(a), was)?;
                    }
                }
                any = true;
            }
        }
        if any {
            self.commit("Paragma: merge")?;
        }
        Ok(())
    }

    /// A file's bytes as git holds them ("HEAD:shop/a.md", ":3:shop/a.md"),
    /// None when it is not there.
    fn held_at(&self, spec: &str) -> Result<Option<Vec<u8>>> {
        if self.git(&["rev-parse", "-q", "--verify", spec]).is_err() {
            return Ok(None);
        }
        let out = self.git_output(&["cat-file", "blob", spec])?;
        if !out.status.success() {
            bail!("git cat-file: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(Some(out.stdout))
    }

    /// Another version of the clone's file `path` written beside it, under
    /// a name nothing else has (one with the same bytes is that copy).
    fn beside(&self, path: &str, bytes: &[u8]) -> Result<String> {
        let side = free_copy(&self.dir, path, bytes)?;
        crate::sync::fsx::write(self.dir.join(&side), bytes)?;
        Ok(side)
    }

    /// Copies what other computers changed into the projects. `before`: the
    /// commit before the merge, which holds each file as it was copied in
    /// (None when everything is new here). A file changed here since then
    /// has both changes joined. `env`: the .env files start to go with this
    /// sync, all of them are looked at. How many files.
    fn copy_out(&self, before: Option<&str>, env: bool) -> Result<usize> {
        let root_path = if self.config.prefix.is_empty() { String::new() } else { format!("{}/", self.config.prefix) };
        let mut changed: Vec<(String, char)> = Vec::new(); // project path, how: A, M, D
        match before {
            Some(b) => {
                let list = self.git(&["diff", "--name-status", "--no-renames", "-z", b, "HEAD"])?;
                let mut parts = list.split('\0').filter(|s| !s.is_empty());
                while let (Some(st), Some(path)) = (parts.next(), parts.next()) {
                    let Some(rel) = path.strip_prefix(&root_path) else { continue };
                    if rel == MARKER
                        || !kept(rel, false, self.env.get())
                        || !self.config.goes(rel)
                        || (env && is_env(rel))
                    {
                        continue;
                    }
                    changed.push((rel.to_string(), st.chars().next().unwrap_or('M')));
                }
                if env {
                    changed.extend(self.clone_files()?.into_iter().filter(|r| is_env(r)).map(|r| (r, 'M')));
                }
            }
            None => changed
                .extend(self.clone_files()?.into_iter().filter(|r| kept(r, false, self.env.get())).map(|r| (r, 'A'))),
        }
        let held = self.held();
        changed.retain(|(rel, _)| !held.contains(rel));
        let projects = self.home.projects_dir();
        let root = self.root();
        let stay = match before {
            Some(b) => self.stays_here(b, env, &changed)?,
            None => BTreeSet::new(),
        };
        let mut by_project: HashMap<String, Vec<(String, bool)>> = HashMap::new();
        for (rel, how) in changed {
            let p = rel.split('/').next().unwrap_or("").to_string();
            let gone = how == 'D';
            if !stay.contains(&rel) && !(gone && self.removals == Removals::Back) {
                by_project.entry(p).or_default().push((rel, gone));
            }
        }
        let mut n = 0;
        for (project, files) in by_project {
            // pg's own writers in that project wait meanwhile
            let _lock = if project.starts_with('.') || project.is_empty() {
                None
            } else {
                Some(WriteLock::take(&projects.join(&project).join(".pg"))?)
            };
            for (rel, gone) in files {
                let here = projects.join(&rel);
                let now = super::fsx::read_optional(&here)?;
                let theirs = if gone { None } else { Some(super::fsx::read(root.join(&rel))?) };
                if now == theirs {
                    continue;
                }
                // as it was copied in; a .env that did not go was not
                let was = match (before, &now) {
                    (Some(b), Some(_)) if !(env && is_env(&rel)) => self.held_at(&format!("{b}:{root_path}{rel}"))?,
                    _ => None,
                };
                match (now, theirs) {
                    (Some(now), None) => {
                        if was.is_some_and(|w| w == now) {
                            crate::sync::fsx::remove_gone(&here)?;
                            remove_empty_dirs(&projects, &rel);
                            n += 1;
                        } // changed here meanwhile: it stays, and goes next time
                    }
                    // left here without any key: theirs, nothing to join
                    (Some(now), Some(theirs)) if is_env(&rel) && guard::drops_keys(&theirs, Some(&now)) => {
                        write_atomic(&here, &theirs)?;
                        n += 1;
                    }
                    (Some(now), Some(theirs)) if was.as_ref() != Some(&now) => {
                        self.join_here(&here, was.as_deref(), &now, &theirs)?;
                        n += 1;
                    }
                    (_, Some(theirs)) => {
                        write_atomic(&here, &theirs)?;
                        n += 1;
                    }
                    (None, None) => {}
                }
            }
        }
        Ok(n)
    }

    /// Of what came in since `before`: the key files that stay as they are
    /// here, their keys being gone there and not moved. Stops the sync when
    /// most of the memory was taken out there.
    fn stays_here(&self, before: &str, env: bool, changed: &[(String, char)]) -> Result<BTreeSet<String>> {
        let projects = self.home.projects_dir();
        let root = self.root();
        let mut came = Vec::new();
        for (rel, how) in changed {
            if *how == 'A' && is_env(rel) {
                came.extend(super::fsx::read_optional(root.join(rel))?);
            }
        }
        let mut stay = BTreeSet::new();
        let mut unsent = Vec::new();
        let mut going = Vec::new();
        for (rel, how) in changed {
            let Some(now) = super::fsx::read_optional(projects.join(rel))? else { continue };
            // (changed here since it was copied in: it goes, as a change does)
            let unchanged = || -> Result<bool> {
                Ok(!(env && is_env(rel)) && self.held_at(&self.spec(before, rel))?.as_ref() == Some(&now))
            };
            if is_env(rel) {
                let theirs = match how {
                    'D' => None,
                    _ => Some(super::fsx::read(root.join(rel))?),
                };
                if theirs.as_ref() != Some(&now)
                    && guard::drops_keys(&now, theirs.as_deref())
                    && !guard::moved(&now, &mut came)
                {
                    stay.insert(rel.clone());
                    if unchanged()? {
                        unsent.push((rel.clone(), fingerprint(&now)));
                    }
                    continue;
                }
            }
            if *how == 'D' && unchanged()? {
                going.push(rel.clone());
            }
        }
        if self.removals == Removals::Ask && !going.is_empty() {
            let added = changed.iter().filter(|(_, how)| *how == 'A').count();
            guard::check(self.files_at(before)?.len(), &going, added, &self.config.place())?;
        }
        let mut keys = guard::Kept::load(self.home);
        // one that came back with its keys is like any file again
        for (rel, how) in changed {
            if *how != 'D' && !stay.contains(rel) {
                keys.here.remove(rel);
            }
        }
        let mut newly = Vec::new();
        if self.removals != Removals::Back {
            for (rel, print) in unsent {
                if keys.here.insert(rel.clone(), print) != Some(print) {
                    newly.push(rel);
                }
            }
        }
        keys.save(self.home)?;
        guard::kept_here(self.home, &newly, &self.config.place());
        Ok(stay)
    }

    /// A project's file changed here and there: a note's lines of both
    /// kept, any other file as it is here with theirs beside it. It goes
    /// with the next sync.
    fn join_here(&self, here: &Path, was: Option<&[u8]>, now: &[u8], theirs: &[u8]) -> Result<()> {
        if let Some(j) = joined(&here.to_string_lossy().replace('\\', "/"), was, now, theirs) {
            write_atomic(here, j.text.as_bytes())?;
            if !j.lost {
                return Ok(());
            }
        }
        let dir = here.parent().context("a file's folder")?;
        let name = here.file_name().context("a file's name")?.to_string_lossy();
        write_atomic(&dir.join(free_copy(dir, &name, theirs)?), theirs)
    }

    /// Sends what is committed; what other computers pushed meanwhile is
    /// taken in first (into `out` too).
    fn push(&self, out: &mut Outcome) -> Result<()> {
        super::progress::set(self.home, "sending to the repository", 0, 0);
        for _ in 0..PUSHES {
            if self.push_once()? {
                return Ok(());
            }
            if self.fetch()? {
                self.take_in(out)?;
                if out.moved_to.is_some() {
                    return Ok(());
                }
            }
        }
        bail!("git push: the repository kept changing; it is tried again on the next sync")
    }

    /// One push; false when another computer pushed since the last fetch.
    fn push_once(&self) -> Result<bool> {
        let Some(head) = self.head() else { return Ok(true) };
        let theirs = format!("origin/{}", self.config.branch);
        let known = self.git(&["rev-parse", "-q", "--verify", &theirs]).map(|s| s.trim().to_string()).ok();
        if known.as_deref() == Some(head.as_str()) {
            return Ok(true);
        }
        let out = self.git_output(&["push", "-q", "origin", &format!("HEAD:refs/heads/{}", self.config.branch)])?;
        if out.status.success() {
            let _ = self.git(&["update-ref", &format!("refs/remotes/{theirs}"), "HEAD"]);
            return Ok(true);
        }
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("rejected") || err.contains("fetch first") || err.contains("non-fast-forward") {
            return Ok(false);
        }
        bail!("git push: {}", err.trim())
    }

    /// Connecting to a repository that already holds a memory: what is
    /// here and what is there are joined (a note both have, with both
    /// sides' lines), committed, and the result copied into the projects.
    pub fn restore(&self) -> Result<Outcome> {
        self.recover()?;
        let mut out = Outcome::default();
        self.settle_env()?;
        let projects = self.home.projects_dir();
        let root = self.root();
        let mut sent = 0;
        let mut seen: HashMap<String, u64> = HashMap::new();
        // two memories made apart: the numbers of this one's records first
        let mut there = Vec::new();
        for rel in self.clone_files()?.into_iter().filter(|r| r.ends_with(".md")) {
            let text = String::from_utf8_lossy(&super::fsx::read(root.join(&rel))?).into_owned();
            there.extend(super::ids::id_of(&rel, &text).map(|id| (rel, id)));
        }
        let mine: Vec<_> = self.local_files()?.into_iter().map(|rel| super::ids::Mine { rel, base: None }).collect();
        out.renumbered = super::ids::make_room(&projects, &mine, &there, &Default::default())?;
        for rel in self.local_files()? {
            let Some(here) = super::fsx::read_optional(projects.join(&rel))? else { continue };
            seen.insert(rel.clone(), fingerprint(&here));
            let there_path = root.join(&rel);
            match super::fsx::read_optional(&there_path)? {
                Some(there) if there == here => continue,
                Some(there) => {
                    let j = joined(&rel, None, &here, &there);
                    let text = j.as_ref().map_or(here.as_slice(), |j| j.text.as_bytes());
                    crate::sync::fsx::write(&there_path, text)?;
                    out.renumbered.extend(j.iter().flat_map(|j| said(&rel, &j.renumbered)));
                    // not all of it in one text: theirs beside it
                    if j.is_none_or(|j| j.lost) {
                        let path = match self.config.prefix.as_str() {
                            "" => rel.clone(),
                            p => format!("{p}/{rel}"),
                        };
                        out.conflicts.push(self.beside(&path, &there)?);
                    }
                }
                None => {
                    if let Some(d) = there_path.parent() {
                        crate::sync::fsx::create_dir_all(d)?;
                    }
                    crate::sync::fsx::write(&there_path, &here)?;
                }
            }
            sent += 1;
        }
        // connected to on purpose: a note that the memory left is taken out
        if sent > 0 || self.moved_to().is_some() {
            self.mark(None)?;
            out.sent = self.commit(&format!("Paragma: {} joined its memory", host()))?;
        }
        // everything there, into the projects
        let held = self.held();
        for rel in self.clone_files()?.into_iter().filter(|r| kept(r, false, self.env.get()) && !held.contains(r)) {
            let bytes = super::fsx::read(root.join(&rel))?;
            let here = projects.join(&rel);
            let project = rel.split('/').next().unwrap_or("");
            if super::fsx::read_optional(&here)?.as_deref() == Some(bytes.as_slice()) {
                continue;
            }
            let _lock = if project.starts_with('.') || !rel.contains('/') {
                None
            } else {
                Some(WriteLock::take(&projects.join(project).join(".pg"))?)
            };
            match super::fsx::read_optional(&here)? {
                // written here since it was joined
                Some(now) if seen.get(&rel) != Some(&fingerprint(&now)) => {
                    self.join_here(&here, None, &now, &bytes)?;
                }
                _ => write_atomic(&here, &bytes)?,
            }
            out.got += 1;
        }
        self.push(&mut out)?;
        crate::sync::fsx::remove_gone(self.pending(JOIN))?;
        out.pg = format::newest(self.marker().as_ref());
        Ok(out)
    }

    // ---------- a memory found there: replaced, taken, removed ----------

    /// The clone made what the repository holds now.
    fn as_there(&self) -> Result<()> {
        self.recover()?;
        if self.fetch()? {
            self.check_fetched()?;
            let theirs = format!("origin/{}", self.config.branch);
            self.git(&["checkout", "-q", "-B", &self.config.branch, &theirs])?;
            self.git(&["reset", "-q", "--hard", &theirs])?;
        }
        Ok(())
    }

    /// The memory there, whole: each file's path and bytes.
    pub fn read_all(&self) -> Result<Vec<(String, Vec<u8>)>> {
        self.as_there()?;
        let root = self.root();
        let mut out = Vec::new();
        for rel in self.clone_files()? {
            out.push((rel.clone(), crate::sync::fsx::read(root.join(&rel))?));
        }
        Ok(out)
    }

    /// The repository made what this computer's memory is (what was there
    /// only taken out; it stays in the history), then synced as one.
    pub fn replace(&self) -> Result<Outcome> {
        self.as_there()?;
        self.copy_in()?;
        self.mark(None)?;
        let sent = self.commit(&format!("Paragma: {} put its memory in place of this one", host()))?;
        let mut out = Outcome { sent, ..Outcome::default() };
        self.push(&mut out)?;
        crate::sync::fsx::remove_gone(self.pending(JOIN))?;
        Ok(out)
    }

    /// This computer's memory made what the repository holds.
    pub fn take(&self) -> Result<Outcome> {
        let files = self.read_all()?;
        let got = take_files(self.home, &files, &self.local_files()?)?;
        let mut out = self.restore()?;
        out.got += got;
        Ok(out)
    }

    /// The memory's files and its marker taken out of the repository (they
    /// stay in its history).
    pub fn remove_all(&self) -> Result<()> {
        for _ in 0..PUSHES {
            self.as_there()?;
            let root = self.root();
            for rel in self.clone_files()? {
                crate::sync::fsx::remove_gone(root.join(&rel))?;
                remove_empty_dirs(&root, &rel);
            }
            crate::sync::fsx::remove_gone(root.join(MARKER))?;
            self.commit("Paragma: the memory taken out")?;
            if self.push_once()? {
                return Ok(());
            }
        }
        bail!("git push: the repository kept changing; try again")
    }

    /// The connection works: the repository's branch is what was pushed.
    pub fn probe(&self) -> Result<()> {
        let head = self.head().context("nothing was committed")?;
        let out = self.git(&["ls-remote", "origin", &format!("refs/heads/{}", self.config.branch)])?;
        let there = out.split_whitespace().next().unwrap_or("");
        if there != head {
            bail!("the repository's branch {} is not what was sent", self.config.branch);
        }
        Ok(())
    }

    /// Every file that goes is in the clone as sent, byte for byte: what
    /// differs.
    pub fn verify(&self) -> Result<Vec<String>> {
        let projects = self.home.projects_dir();
        let root = self.root();
        let mut wrong = Vec::new();
        // what git holds, not only what is in the clone's folder
        let tracked: std::collections::HashSet<String> = self
            .git(&["-c", "core.quotepath=off", "ls-files", "-z"])?
            .split('\0')
            .filter(|l| !l.is_empty())
            .map(|l| match self.config.prefix.as_str() {
                "" => l.to_string(),
                p => l.strip_prefix(&format!("{p}/")).unwrap_or(l).to_string(),
            })
            .collect();
        let local = self.local_files()?;
        let total = local.len();
        for (i, rel) in local.into_iter().enumerate() {
            super::progress::set(self.home, "checking", i + 1, total);
            // a file taken out here meanwhile is not one that went wrong
            let Some(here) = super::fsx::read_optional(projects.join(&rel))? else { continue };
            if !tracked.contains(&rel)
                || super::fsx::read_optional(root.join(&rel))?.as_deref() != Some(here.as_slice())
            {
                wrong.push(rel);
            }
        }
        // and the clone holds no change that was not sent
        if !self.git(&["status", "--porcelain"])?.trim().is_empty() {
            wrong.push("(the clone has changes not sent)".into());
        }
        Ok(wrong)
    }

    /// Leaves a note in this repository that the memory moved, so other
    /// computers follow; with `remove`, the memory's files go from it (they
    /// stay in its history).
    pub fn moved(&self, to: &Config, remove: bool) -> Result<()> {
        let _ = self.fetch().and_then(|found| {
            if found && self.head().is_some() {
                self.check_fetched()?;
                self.merge(&format!("origin/{}", self.config.branch), &mut Outcome::default())
            } else {
                Ok(())
            }
        });
        if remove {
            for rel in self.clone_files()? {
                crate::sync::fsx::remove_file(self.root().join(&rel))?;
                remove_empty_dirs(&self.root(), &rel);
            }
        }
        self.mark(Some(to.place_json()))?;
        self.commit(&format!("Paragma: the memory moved to {}", to.place()))?;
        for _ in 0..PUSHES {
            if self.push_once()? {
                return Ok(());
            }
            // what another computer sent meanwhile comes along to the new place
            if self.fetch()? {
                let before = self.head();
                self.merge(&format!("origin/{}", self.config.branch), &mut Outcome::default())?;
                self.copy_out(before.as_deref(), false)?;
            }
        }
        bail!("git push: the repository kept changing; try again")
    }
}

/// Two versions of a file joined, when it is one of text.
pub(crate) fn joined(rel: &str, was: Option<&[u8]>, here: &[u8], there: &[u8]) -> Option<super::join::Joined> {
    let text = |b: &'_ [u8]| String::from_utf8_lossy(b).into_owned();
    super::join::is_text(rel, &[here, there, was.unwrap_or_default()])
        .then(|| super::join::join(rel, was.map(text).as_deref(), &text(here), &text(there)))
}

/// "shop: r3 is now r5" for a file's rules.
pub(crate) fn said(rel: &str, renumbered: &[(String, String)]) -> Vec<String> {
    let project = rel.split('/').next().unwrap_or("");
    renumbered.iter().map(|(from, to)| format!("{project}: {from} is now {to}")).collect()
}

/// The name a file's other version is kept under: notes.conflict.md.
pub(crate) fn conflict_name(path: &str) -> String {
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    let name = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem}.conflict.{ext}"),
        _ => format!("{name}.conflict"),
    };
    if dir.is_empty() { name } else { format!("{dir}/{name}") }
}

/// A conflict copy's name in `dir` for `bytes`: one not taken, or the one
/// that holds them already.
fn free_copy(dir: &Path, path: &str, bytes: &[u8]) -> Result<String> {
    let first = conflict_name(path);
    let (stem, ext) = first.rsplit_once('.').unwrap_or((first.as_str(), ""));
    let mut name = first.clone();
    let mut i = 1;
    while super::fsx::read_optional(dir.join(&name))?.is_some_and(|b| b != bytes) {
        i += 1;
        name = format!("{stem}-{i}.{ext}");
    }
    Ok(name)
}

pub(crate) fn is_env(rel: &str) -> bool {
    rel.rsplit('/')
        .next()
        .is_some_and(|name| name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("env")))
}

/// What goes into the repository, by its path under projects/: not the
/// indexes, state and lock (.pg/), not this computer's folder links, not
/// files being written, the .env files only when chosen.
pub(crate) fn kept(rel: &str, is_dir: bool, env: bool) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if is_dir {
        return !device_dir(name);
    }
    if rel == ".links" || name.ends_with(".tmp") {
        return false;
    }
    env || !is_env(name)
}

/// Reserved local metadata directories stay local even when the sending
/// and receiving filesystems disagree about case.
pub(super) fn device_dir(name: &str) -> bool {
    name.eq_ignore_ascii_case(".pg") || name.eq_ignore_ascii_case(".git")
}

/// Files below `root`, by their path with '/', as `keep` allows.
pub(crate) fn walk(root: &Path, rel: &str, out: &mut Vec<String>, keep: &dyn Fn(&str, bool) -> bool) -> Result<()> {
    let dir = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if rel.is_empty() && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("list {}", dir.display())),
    };
    for entry in entries {
        let e = entry.with_context(|| format!("read an entry in {}", dir.display()))?;
        let name = e.file_name().to_string_lossy().into_owned();
        let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let t = e.file_type().with_context(|| format!("look at {}", e.path().display()))?;
        if t.is_dir() {
            if keep(&path, true) {
                walk(root, &path, out, keep)?;
            }
        } else if t.is_file() && keep(&path, false) {
            out.push(path);
        }
    }
    Ok(())
}

/// This computer's memory made what `files` hold: each one written, and
/// of `local` (the files that go from here) those not among them taken
/// out. How many changed here.
pub(crate) fn take_files(home: &Home, files: &[(String, Vec<u8>)], local: &[String]) -> Result<usize> {
    let projects = home.projects_dir();
    let names: std::collections::HashSet<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    let mut n = 0;
    for (rel, bytes) in files {
        if super::managed_area(rel) {
            continue;
        }
        let here = projects.join(rel);
        if super::fsx::read_optional(&here)?.as_deref() == Some(bytes.as_slice()) {
            continue;
        }
        let project = rel.split('/').next().unwrap_or("");
        let _lock = if project.starts_with('.') || !rel.contains('/') {
            None
        } else {
            let meta = projects.join(project).join(".pg");
            crate::sync::fsx::create_dir_all(&meta)?;
            Some(WriteLock::take(&meta)?)
        };
        write_atomic(&here, bytes)?;
        n += 1;
    }
    for rel in local {
        if !super::managed_area(rel) && !names.contains(rel.as_str()) {
            crate::sync::fsx::remove_gone(projects.join(rel))?;
            remove_empty_dirs(&projects, rel);
            n += 1;
        }
    }
    Ok(n)
}

/// Removes the folders of `rel` that became empty, up to `root`.
pub(crate) fn remove_empty_dirs(root: &Path, rel: &str) {
    let mut p = PathBuf::from(rel);
    while p.pop() && !p.as_os_str().is_empty() {
        let d = root.join(&p);
        let only_pg = std::fs::read_dir(&d).map(|es| es.flatten().all(|e| e.file_name() == ".pg")).unwrap_or(false);
        // a project left with nothing but its indexes goes with them
        if only_pg && p.components().count() == 1 && d.join(".pg").exists() {
            let _ = crate::safe::remove_tree(&d);
        } else if !crate::safe::remove_empty_dir(&d) && !remove_read_only_dir(&d) {
            break;
        }
    }
}

/// An empty folder a cloud program marked read-only (OneDrive marks its
/// folders so): the mark taken off, then the folder removed.
fn remove_read_only_dir(d: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(d) else { return false };
    let mut perms = meta.permissions();
    if !perms.readonly() || std::fs::read_dir(d).map(|mut es| es.next().is_some()).unwrap_or(true) {
        return false;
    }
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(d, perms).is_ok() && crate::safe::remove_empty_dir(d)
}

/// This computer's name, for commit messages.
pub(crate) fn host() -> String {
    for k in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(h) = std::env::var(k)
            && !h.trim().is_empty()
        {
            return h.trim().to_string();
        }
    }
    std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_else(|_| "a computer".into())
}

#[cfg(test)]
mod safe_sync {
    use super::*;
    #[test]
    fn failed_reads_are_not_deletions() -> Result<()> {
        let d = tempfile::tempdir()?;
        assert!(crate::sync::fsx::read_optional(d.path().join("missing"))?.is_none());
        assert!(crate::sync::fsx::read_optional(d.path()).is_err());
        assert!(!kept("project/SERVICE.ENV", false, false));
        assert!(kept("project/SERVICE.ENV", false, true));
        let p = d.path().join("not-a-directory");
        std::fs::write(&p, b"not a directory")?;
        assert!(walk(&p, "", &mut vec![], &|_, _| true).is_err());
        Ok(())
    }

    #[test]
    fn a_shared_copy_has_the_same_bytes_and_its_own_life() -> Result<()> {
        let d = tempfile::tempdir()?;
        let (from, to, scratch) = (d.path().join("a.bin"), d.path().join("b.bin"), d.path().join("scratch"));
        let bytes = vec![7u8; BIG];
        std::fs::write(&from, &bytes)?;
        std::fs::write(&to, b"older")?;
        assert!(crate::sync::fsx::share(&from, &to, &scratch, &bytes));
        assert!(std::fs::read(&to)? == bytes && !scratch.exists());
        std::fs::write(&from, b"changed")?;
        assert!(std::fs::read(&to)? == bytes, "a change on one side stays there");
        // changed since it was read: the copy is not taken
        assert!(!crate::sync::fsx::share(&from, &to, &scratch, &bytes));
        assert!(std::fs::read(&to)? == bytes && !scratch.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn copies_of_env_files_are_private() -> Result<()> {
        use crate::sync::store::{Folder, Store};
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir()?;
        let folder = Folder::new(d.path().to_owned());
        folder.write("service.env", b"test value")?;
        crate::sync::fsx::write(d.path().join("mirror.env"), b"test value")?;
        for name in ["service.env", "mirror.env"] {
            assert_eq!(std::fs::metadata(d.path().join(name))?.permissions().mode() & 0o077, 0);
        }
        assert_eq!(folder.list()?.len(), 2);
        Ok(())
    }
}
