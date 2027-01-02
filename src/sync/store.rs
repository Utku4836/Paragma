//! The memory kept in a place of files: a cloud folder on this computer
//! (OneDrive, Google Drive, Dropbox, iCloud: their own program carries it)
//! or a WebDAV server (Nextcloud and others). One sync logic for both,
//! over a `Store` that lists, reads, writes and removes files.
//!
//! Each sync compares three versions of every file: here (the projects),
//! there (the place), and the base (both as they were at the last sync,
//! kept in `<home>/git/base/`). A file changed on one side goes to the
//! other; changed on both, a note's lines are joined (git merge-file with
//! the base), and where both changed the same lines this computer's stays
//! and the other one is kept beside it as `name.conflict.md`, as with git.
//! The copies a cloud program makes when two computers changed a file at
//! once (OneDrive's `name-COMPUTER.md`, Dropbox's `name (… conflicted copy
//! 2026-01-02).md`, Google Drive's `name (1).md`, iCloud's `name 2.md`)
//! become such a `.conflict.md` too. Every file written there is read back
//! and compared.

use super::guard::{self, Removals};
use super::repo::{conflict_name, device_dir, fingerprint, kept, remove_empty_dirs, walk};
use super::{Config, MARKER, format};
use crate::project::Home;
use crate::project::files::{WriteLock, write_atomic};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A file there: its path with '/', a stamp that changes when the file
/// does (its time and size, or its ETag), and whether it is whole (a file
/// a cloud program is still bringing in is left for the next sync).
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub rel: String,
    pub stamp: String,
    pub settled: bool,
}

/// Files a place holds other than they were written: a write cut short, or
/// another computer's written over it at the same moment.
#[derive(Debug)]
pub struct ReadBack {
    pub rels: Vec<String>,
    pub place: String,
}

impl std::fmt::Display for ReadBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} in {} reads back other than written", self.rels.join(", "), self.place)
    }
}

impl std::error::Error for ReadBack {}

/// A place that holds files.
pub trait Store {
    /// Every file below the root.
    fn list(&self) -> Result<Vec<Listed>>;
    fn read(&self, rel: &str) -> Result<Vec<u8>>;
    /// A file, or None when it is not there (any other failure is an
    /// error: a server down is not a file missing).
    fn read_opt(&self, rel: &str) -> Result<Option<Vec<u8>>>;
    /// Writes the file whole (never half), reads it back to check it, and
    /// says its stamp there now.
    fn write(&self, rel: &str, bytes: &[u8]) -> Result<String>;
    fn remove(&self, rel: &str) -> Result<()>;
    /// Where it is, for people.
    fn place(&self) -> String;
    /// Many files read: each, or None when it is not there. A place that
    /// can ask for several at once (WebDAV) does; others one by one.
    fn read_many(&self, rels: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        rels.iter().map(|r| self.read_opt(r)).collect()
    }
    /// Many files written, each as `write` does (whole, read back): their
    /// stamps, in order.
    fn write_many(&self, files: &[(String, Vec<u8>)]) -> Result<Vec<String>> {
        files.iter().map(|(r, b)| self.write(r, b)).collect()
    }
}

/// A folder on this computer.
pub struct Folder {
    pub root: PathBuf,
    /// A file changed this recently may still be arriving: left for the
    /// next sync.
    pub settle: std::time::Duration,
}

/// The name a file is written under before it takes its own.
const TEMP: &str = ".~pg-";

impl Folder {
    pub fn new(root: PathBuf) -> Folder {
        Folder { root, settle: std::time::Duration::from_secs(2) }
    }
}

impl Store for Folder {
    fn list(&self) -> Result<Vec<Listed>> {
        if !self.root.is_dir() {
            bail!("{} is not there (is the cloud's program running?)", self.root.display());
        }
        let mut files = Vec::new();
        walk(&self.root, "", &mut files, &|rel, _| {
            !super::managed_area(rel) && !rel.rsplit('/').next().unwrap_or(rel).starts_with(TEMP)
        })?;
        let now = std::time::SystemTime::now();
        let mut out = Vec::with_capacity(files.len());
        for rel in files {
            let m = crate::sync::fsx::metadata(self.root.join(&rel))?;
            let at = m.modified().unwrap_or(std::time::UNIX_EPOCH);
            let settled = now.duration_since(at).unwrap_or_default() >= self.settle;
            out.push(Listed { rel, stamp: stamp(&m), settled });
        }
        Ok(out)
    }

    fn read(&self, rel: &str) -> Result<Vec<u8>> {
        std::fs::read(self.root.join(rel)).with_context(|| format!("read {rel} in {}", self.root.display()))
    }

    fn read_opt(&self, rel: &str) -> Result<Option<Vec<u8>>> {
        match std::fs::read(self.root.join(rel)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("read {rel} in {}", self.root.display())),
        }
    }

    fn write(&self, rel: &str, bytes: &[u8]) -> Result<String> {
        let to = self.root.join(rel);
        let dir = to.parent().context("a file's folder")?;
        crate::sync::fsx::create_dir_all(dir)?;
        // A private file from creation. The unique, ignored name also
        // keeps concurrent writes from sharing a temporary copy.
        let mut tmp = tempfile::Builder::new().prefix(TEMP).tempfile_in(dir)?;
        std::io::Write::write_all(&mut tmp, bytes)
            .with_context(|| format!("write {rel} in {}", self.root.display()))?;
        #[allow(clippy::disallowed_methods, reason = "a file in the sync's place, not memory")]
        let put = tmp.persist(&to);
        put.with_context(|| format!("put {rel} in place in {}", self.root.display()))?;
        if std::fs::read(&to).ok().as_deref() != Some(bytes) {
            return Err(ReadBack { rels: vec![rel.to_string()], place: self.place() }.into());
        }
        Ok(stamp(&crate::sync::fsx::metadata(&to)?))
    }

    fn remove(&self, rel: &str) -> Result<()> {
        crate::sync::fsx::remove_gone(self.root.join(rel))
            .with_context(|| format!("remove {rel} in {}", self.root.display()))?;
        remove_empty_dirs(&self.root, rel);
        Ok(())
    }

    fn place(&self) -> String {
        self.root.display().to_string()
    }
}

/// A file's stamp in a folder: its time and size.
fn stamp(m: &std::fs::Metadata) -> String {
    let ns =
        m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{ns}-{}", m.len())
}

/// What a sync did.
pub use super::repo::Outcome;

/// A file as it was at the last sync: its bytes' fingerprint here and
/// there, and its stamp there.
#[derive(Clone, Debug, PartialEq)]
struct Was {
    hash: u64,
    stamp: String,
}

/// One sync between the projects and a store.
pub struct Mirror<'a> {
    home: &'a Home,
    config: &'a Config,
    store: &'a dyn Store,
    /// pg's copy of each file as it was at the last sync, for joining.
    base_dir: PathBuf,
    env: std::cell::Cell<bool>,
    /// Files read from the place ahead, all at once (a sync that will take
    /// them): taken from here before asking the place.
    fetched: std::cell::RefCell<BTreeMap<String, Vec<u8>>>,
    /// Files changed only here, written to the place together at the end
    /// of the sync.
    sending: std::cell::RefCell<Vec<(String, Vec<u8>)>>,
    /// What the owner said about files gone from one side.
    removals: Removals,
    /// Key files gone here that stay in the place, and those gone there
    /// that stay here (sync/guard.rs).
    stay_there: std::cell::RefCell<BTreeSet<String>>,
    stay_here: std::cell::RefCell<BTreeSet<String>>,
}

impl<'a> Mirror<'a> {
    pub fn new(home: &'a Home, config: &'a Config, store: &'a dyn Store) -> Mirror<'a> {
        Mirror {
            home,
            config,
            store,
            base_dir: super::dir(home).join("base"),
            env: std::cell::Cell::new(config.env && !config.public),
            fetched: Default::default(),
            sending: Default::default(),
            removals: Removals::default(),
            stay_there: Default::default(),
            stay_here: Default::default(),
        }
    }

    /// With what the owner said about files gone from one side.
    pub fn removing(mut self, removals: Removals) -> Mirror<'a> {
        self.removals = removals;
        self
    }

    fn manifest_path(&self) -> PathBuf {
        super::dir(self.home).join("base.json")
    }

    fn load_base(&self) -> BTreeMap<String, Was> {
        let Some(v) =
            std::fs::read_to_string(self.manifest_path()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            return BTreeMap::new();
        };
        // a base of another place says nothing about this one
        if v["place"].as_str() != Some(self.config.remote.as_str()) {
            return BTreeMap::new();
        }
        v["files"]
            .as_object()
            .map(|o| {
                o.iter()
                    .filter_map(|(k, w)| {
                        Some((
                            k.clone(),
                            Was {
                                hash: u64::from_str_radix(w["hash"].as_str()?, 16).ok()?,
                                stamp: w["stamp"].as_str().unwrap_or("").to_string(),
                            },
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn save_base(&self, base: &BTreeMap<String, Was>) -> Result<()> {
        let files: serde_json::Map<String, Value> = base
            .iter()
            .map(|(k, w)| (k.clone(), json!({ "hash": format!("{:016x}", w.hash), "stamp": w.stamp })))
            .collect();
        let v = json!({ "place": self.config.remote, "files": files });
        write_atomic(&self.manifest_path(), serde_json::to_string(&v)?.as_bytes())
    }

    /// A file's content at the last sync, kept for joining notes.
    fn base_text(&self, rel: &str) -> Option<Vec<u8>> {
        std::fs::read(self.base_dir.join(rel)).ok()
    }

    fn keep_base_text(&self, rel: &str, bytes: Option<&[u8]>) {
        let p = self.base_dir.join(rel);
        match bytes {
            Some(b) if is_text(rel) => {
                if let Some(d) = p.parent() {
                    let _ = crate::safe::create_dir(d);
                }
                let _ = crate::sync::fsx::write(&p, b);
            }
            _ => {
                let _ = crate::safe::remove(&p);
            }
        }
    }

    // ---------- the marker: the memory is here, which one, moved ----------

    pub fn marker(&self) -> Option<Value> {
        self.marker_checked().ok().flatten()
    }

    /// The marker, None when it is not there; a place that cannot be read
    /// is an error, not a memory gone.
    pub fn marker_checked(&self) -> Result<Option<Value>> {
        Ok(self.store.read_opt(MARKER)?.and_then(|b| serde_json::from_slice(&b).ok()))
    }

    fn mark(&self, moved_to: Option<Value>) -> Result<()> {
        let was = self.known_marker()?;
        let at = was.as_ref().and_then(|m| m["env_at"].as_i64()).unwrap_or(0).max(self.config.env_at);
        let text = format::marker_text(was.as_ref(), &self.config.id, self.env.get(), at, moved_to)?;
        self.store.write(MARKER, text.as_bytes()).map(|_| ())
    }

    /// The marker of a memory kept in a way this pg knows; another one is
    /// left alone.
    fn known_marker(&self) -> Result<Option<Value>> {
        let marker = self.marker_checked()?;
        marker.as_ref().map_or(Ok(()), format::check_marker)?;
        Ok(marker)
    }

    /// The .env setting changed last, on any computer, counts.
    fn settle_env(&self, m: &Value) -> Result<()> {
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

    // ---------- what goes ----------

    /// The files of the projects that go, by their path under projects/.
    fn local_files(&self) -> Result<Vec<String>> {
        let held = self.held();
        let mut out = Vec::new();
        walk(&self.home.projects_dir(), "", &mut out, &|rel, is_dir| {
            kept(rel, is_dir, self.env.get()) && (is_dir || !held.contains(rel)) && self.config.goes(rel)
        })?;
        Ok(out)
    }

    /// Files kept with notes that stay on this computer (not sent, or over
    /// the limit): neither sent nor taken out of the place.
    fn held(&self) -> std::collections::HashSet<String> {
        let send = self.config.attachments && !self.config.public;
        let most = self.config.attach_mb * 1024 * 1024;
        crate::project::attach::all(&self.home.projects_dir())
            .into_iter()
            .filter(|(_, size)| !send || *size > most)
            .map(|(rel, _)| rel)
            .collect()
    }

    // ---------- one sync ----------

    pub fn sync(&self) -> Result<Outcome> {
        let mut out = Outcome::default();
        let mut base = self.load_base();
        // the projects that stay here: set aside, untouched, kept as they were
        let aside: BTreeMap<String, Was> =
            base.iter().filter(|(k, _)| !self.config.goes(k)).map(|(k, v)| (k.clone(), v.clone())).collect();
        base.retain(|k, _| self.config.goes(k));
        let before = base.clone();
        let done = self.sync_files(&mut base, &mut out);
        self.fetched.borrow_mut().clear();
        let unsent = std::mem::take(&mut *self.sending.borrow_mut());
        if let Err(e) = &done {
            // a sync cut short keeps what it did: a file it took in or sent
            // is synced. Else the next change to it, on any computer, would
            // be taken as both sides changing it
            self.settle_unsent(e, &unsent, &mut base);
        }
        if out.moved_to.is_none() && (done.is_ok() || base != before) {
            base.extend(aside);
            let saved = self.save_base(&base);
            if done.is_ok() {
                saved?;
                guard::kept_there(self.home, self.stay_there.borrow().clone(), &self.store.place())?;
            }
        }
        done.map(|()| out)
    }

    /// The sync itself, `base` kept up to date file by file.
    fn sync_files(&self, base: &mut BTreeMap<String, Was>, out: &mut Outcome) -> Result<()> {
        if !self.home.projects_dir().is_dir() {
            // the whole folder gone is not every note taken out by someone
            base.clear();
        }
        let marker = self.known_marker()?;
        out.pg = format::newest(marker.as_ref());
        match marker {
            Some(m) => {
                if let Some(to) = m.get("moved_to").filter(|v| !v.is_null()) {
                    out.moved_to = Some(to.to_string());
                    return Ok(());
                }
                self.settle_env(&m)?;
                if format::behind(&m) {
                    self.mark(None)?;
                }
            }
            // synced here before, and the memory is not there now: never
            // taken as everything deleted
            None if !base.is_empty() => bail!(
                "the memory is not in {} now (taken out, or its cloud program still bringing it in?): nothing was changed here",
                self.store.place()
            ),
            None => self.mark(None)?,
        }
        let listed = self.store.list()?;
        // the marker is there: a listing without it is not the whole one,
        // and what it leaves out was not taken out
        if !listed.iter().any(|l| l.rel == MARKER) {
            bail!("{} did not list all its files: nothing was changed", self.store.place());
        }
        // the .env files turned off: taken out of the place (each time:
        // another computer may send them again until it knows)
        if !self.env.get() {
            for l in listed.iter().filter(|l| is_env(&l.rel) && kept(&l.rel, false, true) && self.config.goes(&l.rel)) {
                self.store.remove(&l.rel)?;
                base.remove(&l.rel);
                out.sent += 1;
            }
        }
        let listed: Vec<Listed> =
            if self.env.get() { listed } else { listed.into_iter().filter(|l| !is_env(&l.rel)).collect() };
        let busy: BTreeSet<String> = listed.iter().filter(|l| !l.settled).map(|l| l.rel.clone()).collect();
        let mut there: BTreeMap<String, String> = listed
            .into_iter()
            .filter(|l| {
                l.settled
                    && l.rel != MARKER
                    && !l.rel.starts_with(".paragma-probe")
                    && kept(&l.rel, false, true)
                    && !l.rel.split('/').any(device_dir)
                    && self.config.goes(&l.rel)
            })
            .map(|l| (l.rel, l.stamp))
            .collect();
        let projects = self.home.projects_dir();
        let here: BTreeSet<String> = self.local_files()?.into_iter().collect();
        let held = self.held();
        // most of the files gone from one side at once: said, not followed.
        // Moved or archived ones are not gone, they have come up elsewhere
        let new_there: Vec<&String> = there.keys().filter(|r| !base.contains_key(*r)).collect();
        let new_here: Vec<&String> = here.iter().filter(|r| !base.contains_key(*r)).collect();
        let (stay_there, stay_here) = self.keys_staying(base, &here, &there)?;
        // (projects staying here, and .env files turned off, are not gone)
        let counts = |r: &&String| self.config.goes(r) && (self.env.get() || !is_env(r));
        let all = base.keys().filter(counts).count();
        // (with no stamp: kept here by an earlier sync, not gone since)
        let gone_there: Vec<String> = base
            .keys()
            .filter(counts)
            .filter(|r| !there.contains_key(*r) && !busy.contains(*r) && !stay_here.contains(*r))
            .filter(|r| !base[*r].stamp.is_empty())
            .cloned()
            .collect();
        let gone_here: Vec<String> = base
            .keys()
            .filter(counts)
            .filter(|r| !here.contains(*r) && !held.contains(*r) && !stay_there.contains(*r))
            .cloned()
            .collect();
        match self.removals {
            Removals::Ask => {
                guard::check(all, &gone_there, new_there.len(), &self.store.place())?;
                guard::check(all, &gone_here, new_here.len(), "this computer")?;
            }
            Removals::Take => {}
            Removals::Back => {
                // as if never synced: each goes back to the side that lost it
                // (one that moved is not lost)
                let mut moved = BTreeSet::new();
                for rel in new_here {
                    moved.extend(super::fsx::read_optional(projects.join(rel))?.map(|b| fingerprint(&b)));
                }
                let held_back: Vec<String> =
                    base.iter().filter(|(_, w)| w.stamp.is_empty()).map(|(r, _)| r.clone()).collect();
                for rel in gone_here.iter().chain(&gone_there).chain(&stay_there).chain(&stay_here).chain(&held_back) {
                    let kept = stay_there.contains(rel) || stay_here.contains(rel);
                    if base.get(rel).is_some_and(|w| kept || !moved.contains(&w.hash)) {
                        base.remove(rel);
                        self.keep_base_text(rel, None);
                    }
                }
            }
        }
        // a cloud program's copies of a file two computers changed at once
        for (copy, of) in client_copies(&there, base) {
            let bytes = self.store.read(&copy)?;
            let side = free_name(&conflict_name(&of), &there, &projects, &busy)?;
            let s = self.store.write(&side, &bytes)?;
            self.store.remove(&copy)?;
            there.remove(&copy);
            there.insert(side.clone(), s);
            out.conflicts.push(side);
        }
        // what this sync will take from the place: read all at once
        let wanted: Vec<String> = there
            .iter()
            .filter(|(rel, stamp)| {
                let was = base.get(*rel).map(|w| w.stamp.as_str()).filter(|s| !s.is_empty());
                was != Some(stamp.as_str())
                    && !busy.contains(*rel)
                    && !held.contains(*rel)
                    && kept(rel, false, self.env.get())
            })
            .map(|(rel, _)| rel.clone())
            .collect();
        if !wanted.is_empty() {
            let got = self.store.read_many(&wanted)?;
            {
                let mut f = self.fetched.borrow_mut();
                for (rel, bytes) in wanted.into_iter().zip(got) {
                    if let Some(b) = bytes {
                        f.insert(rel, b);
                    }
                }
            }
            self.renamed_there(base, &there)?;
            self.renamed_here(base, &mut there)?;
            let here: BTreeSet<String> = self.local_files()?.into_iter().collect();
            self.moved_and_changed(&here, base, &mut there)?;
            self.make_room(&here, base, out)?;
        }
        let here: BTreeSet<String> = self.local_files()?.into_iter().collect();
        let (stay_there, stay_here) = self.keys_staying(base, &here, &there)?;
        self.stay_there.replace(stay_there);
        self.stay_here.replace(stay_here);
        let mut all: BTreeSet<String> = here;
        all.extend(there.keys().cloned());
        all.extend(base.keys().cloned());
        all.retain(|r| !busy.contains(r));
        // one project at a time, pg's own writers there waiting meanwhile
        let mut by_project: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for rel in all {
            if held.contains(&rel) || !kept(&rel, false, self.env.get()) {
                continue;
            }
            by_project.entry(rel.split('/').next().unwrap_or("").to_string()).or_default().push(rel);
        }
        let total: usize = by_project.values().map(Vec::len).sum();
        let mut done = 0;
        for (project, files) in by_project {
            let _lock = if project.starts_with('.') || project.is_empty() || !files.iter().all(|f| f.contains('/')) {
                None
            } else {
                crate::sync::fsx::create_dir_all(projects.join(&project).join(".pg"))?;
                Some(WriteLock::take(&projects.join(&project).join(".pg"))?)
            };
            for rel in files {
                self.one(&rel, &projects, &busy, base, &mut there, out)?;
                done += 1;
                super::progress::set(self.home, "syncing", done, total);
            }
        }
        self.fetched.borrow_mut().clear();
        // what changed only here, written together (kept in `sending` until
        // it is there, for `settle_unsent` should the writing fail)
        let sending = self.sending.borrow().clone();
        if !sending.is_empty() {
            super::progress::set(self.home, "sending", 0, sending.len());
            let stamps = self.store.write_many(&sending)?;
            self.sending.borrow_mut().clear();
            for ((rel, bytes), s) in sending.iter().zip(stamps) {
                there.insert(rel.clone(), s.clone());
                base.insert(rel.clone(), Was { hash: fingerprint(bytes), stamp: s });
                self.keep_base_text(rel, Some(bytes));
            }
        }
        Ok(())
    }

    /// A note's text among the files read ahead, and its id.
    fn note_there(&self, rel: &str) -> Option<(String, String)> {
        let text = String::from_utf8(self.fetched.borrow().get(rel)?.clone()).ok()?;
        super::ids::id_of(rel, &text).map(|id| (id, text))
    }

    /// Projects another computer renamed take their new name here too, with
    /// what was written under the old one meanwhile.
    fn renamed_there(&self, base: &mut BTreeMap<String, Was>, there: &BTreeMap<String, String>) -> Result<()> {
        let new: Vec<(String, String)> = self
            .fetched
            .borrow()
            .iter()
            .filter_map(|(rel, bytes)| {
                let (name, "project.md") = rel.split_once('/')? else { return None };
                (!base.contains_key(rel)).then(|| (name.to_string(), String::from_utf8_lossy(bytes).into_owned()))
            })
            .collect();
        for (name, note) in new {
            let gone = |old: &str| {
                let note = format!("{old}/project.md");
                base.contains_key(&note) && !there.contains_key(&note)
            };
            let Some(old) = super::ids::follow_rename(self.home, &name, &note, gone)? else { continue };
            let prefix = format!("{old}/");
            let known: Vec<String> = base.keys().filter(|r| r.starts_with(&prefix)).cloned().collect();
            for rel in known {
                let Some(was) = base.remove(&rel) else { continue };
                let to = crate::cli::mv::renamed_path(&rel, &old, &name);
                let text = self.base_text(&rel);
                self.keep_base_text(&rel, None);
                self.keep_base_text(&to, text.as_deref());
                base.insert(to, was);
            }
        }
        Ok(())
    }

    /// What other computers wrote in a project under the name it had before
    /// it was renamed here goes to it.
    fn renamed_here(&self, base: &mut BTreeMap<String, Was>, there: &mut BTreeMap<String, String>) -> Result<()> {
        let projects = self.home.projects_dir();
        for p in self.home.projects() {
            let note = std::fs::read_to_string(p.dir.join("project.md")).unwrap_or_default();
            for old in super::ids::names_before(&note) {
                let known = base.keys().any(|r| r.starts_with(&format!("{old}/")));
                if self.home.project(&old).is_some() || !known || there.contains_key(&format!("{}/project.md", p.name))
                {
                    continue;
                }
                let came: Vec<(String, Vec<u8>)> = self
                    .fetched
                    .borrow()
                    .iter()
                    .filter(|(r, _)| r.starts_with(&format!("{old}/")))
                    .map(|(r, b)| (r.clone(), b.clone()))
                    .collect();
                for (rel, theirs) in came {
                    let to = crate::cli::mv::renamed_path(&rel, &old, &p.name);
                    let _lock = WriteLock::take(&p.dir.join(".pg"))?;
                    let was = self.base_text(&rel);
                    let text = match super::fsx::read_optional(projects.join(&to))? {
                        None => theirs,
                        Some(now) => match super::repo::joined(&to, was.as_deref(), &now, &theirs) {
                            Some(j) if !j.lost => j.text.into_bytes(),
                            // not to be put into one text: both stay, as two files
                            _ if now != theirs => continue,
                            _ => now,
                        },
                    };
                    write_atomic(&projects.join(&to), &text)?;
                    self.store.remove(&rel)?;
                    there.remove(&rel);
                    base.remove(&rel);
                    self.keep_base_text(&rel, None);
                    self.fetched.borrow_mut().remove(&rel);
                }
            }
        }
        Ok(())
    }

    /// Notes moved on one side and changed on the other: the change goes to
    /// the note's new place, the old one is gone.
    fn moved_and_changed(
        &self,
        here: &BTreeSet<String>,
        base: &mut BTreeMap<String, Was>,
        there: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        let projects = self.home.projects_dir();
        let read = |rel: &str| -> Result<Option<String>> {
            Ok(super::fsx::read_optional(projects.join(rel))?.and_then(|b| String::from_utf8(b).ok()))
        };
        let project = |rel: &str| rel.split('/').next().unwrap_or("").to_string();
        // gone from one side since the last sync, still on the other
        let moved: Vec<String> =
            base.keys().filter(|r| !(here.contains(*r) && there.contains_key(*r))).cloned().collect();
        for old in moved {
            let Some(was) = self.base_text(&old).and_then(|b| String::from_utf8(b).ok()) else { continue };
            let Some(id) = super::ids::id_of(&old, &was) else { continue };
            let new = |rel: &String| !base.contains_key(rel) && project(rel) == project(&old);
            if here.contains(&old) {
                // moved there; is it changed here?
                let Some(now) = read(&old)?.filter(|now| *now != was) else { continue };
                let found = there
                    .keys()
                    .filter(|r| new(r))
                    .find_map(|r| self.note_there(r).filter(|(x, _)| *x == id).map(|(_, text)| (r.clone(), text)));
                let Some((to, theirs)) = found.filter(|(to, _)| !here.contains(to)) else { continue };
                let j = super::join::join(&to, Some(&was), &now, &theirs);
                write_atomic(&projects.join(&to), j.text.as_bytes())?;
                crate::sync::fsx::remove_gone(projects.join(&old))?;
                remove_empty_dirs(&projects, &old);
                let stamp = there.get(&to).cloned().unwrap_or_default();
                self.keep_base_text(&to, Some(theirs.as_bytes()));
                base.insert(to, Was { hash: fingerprint(theirs.as_bytes()), stamp });
            } else {
                let mut found = None;
                for r in here.iter().filter(|r| new(r)) {
                    if let Some(text) = read(r)?.filter(|t| super::ids::id_of(r, t).as_ref() == Some(&id)) {
                        found = Some((r.clone(), text));
                        break;
                    }
                }
                let Some((to, now)) = found else { continue };
                if !there.contains_key(&old) {
                    // moved on both sides: one note, in the place it has there
                    let place = there
                        .keys()
                        .filter(|r| new(r))
                        .find_map(|r| self.note_there(r).filter(|(x, _)| *x == id).map(|(_, text)| (r.clone(), text)));
                    let Some((place, theirs)) = place.filter(|(p, _)| *p != to && !here.contains(p)) else { continue };
                    let j = super::join::join(&place, Some(&was), &now, &theirs);
                    write_atomic(&projects.join(&place), j.text.as_bytes())?;
                    crate::sync::fsx::remove_gone(projects.join(&to))?;
                    remove_empty_dirs(&projects, &to);
                    let stamp = there.get(&place).cloned().unwrap_or_default();
                    self.keep_base_text(&place, Some(theirs.as_bytes()));
                    base.insert(place, Was { hash: fingerprint(theirs.as_bytes()), stamp });
                    base.remove(&old);
                    self.keep_base_text(&old, None);
                    continue;
                }
                // moved here; is it changed there?
                let Some((_, theirs)) = self.note_there(&old).filter(|(_, t)| *t != was) else { continue };
                let j = super::join::join(&to, Some(&was), &now, &theirs);
                write_atomic(&projects.join(&to), j.text.as_bytes())?;
                self.store.remove(&old)?;
                there.remove(&old);
            }
            base.remove(&old);
            self.keep_base_text(&old, None);
        }
        Ok(())
    }

    /// This computer's new records leave the numbers the others gave
    /// meanwhile (ids.rs).
    fn make_room(&self, here: &BTreeSet<String>, base: &BTreeMap<String, Was>, out: &mut Outcome) -> Result<()> {
        let new: Vec<String> =
            self.fetched.borrow().keys().filter(|r| r.ends_with(".md") && !base.contains_key(*r)).cloned().collect();
        let theirs: Vec<(String, String)> =
            new.into_iter().filter_map(|r| self.note_there(&r).map(|(id, _)| (r, id))).collect();
        let rules: Vec<(String, String)> = self
            .fetched
            .borrow()
            .iter()
            .filter(|(r, _)| super::ids::is_rules(r))
            .map(|(r, b)| (r.clone(), String::from_utf8_lossy(b).into_owned()))
            .collect();
        if theirs.is_empty() && rules.is_empty() {
            return Ok(());
        }
        let projects = self.home.projects_dir();
        let mut mine = Vec::new();
        for rel in here.iter().filter(|r| r.ends_with(".md")) {
            let Some(bytes) = super::fsx::read_optional(projects.join(rel))? else { continue };
            let was = base.get(rel);
            if was.is_some_and(|w| w.hash == fingerprint(&bytes)) {
                continue;
            }
            // (what it was is not known: nothing in it is taken for new)
            let had = self.base_text(rel).and_then(|b| String::from_utf8(b).ok());
            let had = was.map(|_| had.unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned()));
            mine.push(super::ids::Mine { rel: rel.clone(), base: had });
        }
        // a note both sides had that is elsewhere now keeps its number
        let known = base
            .keys()
            .filter_map(|r| {
                let text = String::from_utf8(self.base_text(r)?).ok()?;
                Some((r.split('/').next().unwrap_or("").to_string(), super::ids::id_of(r, &text)?))
            })
            .collect();
        out.renumbered.extend(super::ids::make_room(&projects, &mine, &theirs, &known)?);
        for (rel, text) in rules {
            out.renumbered.extend(super::ids::make_room_for_rules(&projects, &mine, &rel, &text)?);
        }
        Ok(())
    }

    /// After a sync cut short: each file it was sending that is there now
    /// as this computer sent it counts as synced. One that is there only
    /// in part counts as not changed there, so the next sync sends it again
    /// and does not take the damaged one in.
    fn settle_unsent(&self, err: &anyhow::Error, unsent: &[(String, Vec<u8>)], base: &mut BTreeMap<String, Was>) {
        let wrong: BTreeSet<String> = err
            .chain()
            .find_map(|e| e.downcast_ref::<ReadBack>())
            .map(|r| r.rels.iter().cloned().collect())
            .unwrap_or_default();
        if unsent.is_empty() && wrong.is_empty() {
            return;
        }
        let Ok(listed) = self.store.list() else { return };
        let stamps: BTreeMap<String, String> = listed.into_iter().map(|l| (l.rel, l.stamp)).collect();
        let projects = self.home.projects_dir();
        for rel in &wrong {
            let (Some(stamp), Ok(here)) = (stamps.get(rel), std::fs::read(projects.join(rel))) else { continue };
            // anything but the start of what was sent is another computer's
            // version: joined by the next sync, never written over
            if !self.store.read(rel).is_ok_and(|there| there.len() < here.len() && here.starts_with(&there)) {
                continue;
            }
            // (a base that is not this computer's version: it still has to go)
            let now = fingerprint(&here);
            let hash = base.get(rel).map(|w| w.hash).filter(|h| *h != now).unwrap_or(!now);
            base.insert(rel.clone(), Was { hash, stamp: stamp.clone() });
        }
        let mine: Vec<&(String, Vec<u8>)> =
            unsent.iter().filter(|(rel, _)| !wrong.contains(rel) && stamps.contains_key(rel)).collect();
        if mine.is_empty() {
            return;
        }
        let rels: Vec<String> = mine.iter().map(|(rel, _)| rel.clone()).collect();
        let Ok(there) = self.store.read_many(&rels) else { return };
        for ((rel, bytes), got) in mine.into_iter().zip(there) {
            if got.as_deref() == Some(bytes.as_slice()) {
                base.insert(rel.clone(), Was { hash: fingerprint(bytes), stamp: stamps[rel].clone() });
                self.keep_base_text(rel, Some(bytes));
            }
        }
    }

    /// The key files that lost their keys on one side and are not moved to
    /// another key file: (gone or emptied here, gone there). Neither is
    /// followed, unless the owner said the ones gone here are.
    fn keys_staying(
        &self,
        base: &BTreeMap<String, Was>,
        here: &BTreeSet<String>,
        there: &BTreeMap<String, String>,
    ) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
        let (mut out, mut back) = (BTreeSet::new(), BTreeSet::new());
        if !self.env.get() {
            return Ok((out, back));
        }
        let projects = self.home.projects_dir();
        let (mut came_here, mut came_there) = (Vec::new(), Vec::new());
        for rel in here.iter().filter(|r| is_env(r) && !base.contains_key(*r)) {
            came_here.extend(super::fsx::read_optional(projects.join(rel))?);
        }
        for rel in there.keys().filter(|r| is_env(r) && !base.contains_key(*r)) {
            came_there.extend(self.store.read_opt(rel)?);
        }
        for (rel, was) in base.iter().filter(|(r, _)| is_env(r)) {
            let now = match here.contains(rel) {
                true => super::fsx::read_optional(projects.join(rel))?,
                false => None,
            };
            if self.removals != Removals::Take
                && there.contains_key(rel)
                && now.as_deref().map(fingerprint) != Some(was.hash)
            {
                // (what it was is not known: a file gone is kept)
                let old = self.base_text(rel);
                if old.as_deref().map_or(now.is_none(), |old| {
                    guard::drops_keys(old, now.as_deref()) && !guard::moved(old, &mut came_here)
                }) {
                    out.insert(rel.clone());
                }
            }
            if let Some(now) = &now
                && !there.contains_key(rel)
                && !was.stamp.is_empty()
                && !guard::moved(now, &mut came_there)
            {
                back.insert(rel.clone());
            }
        }
        Ok((out, back))
    }

    /// A file of the place: read ahead with the others, else now.
    fn fetch(&self, rel: &str) -> Result<Vec<u8>> {
        match self.fetched.borrow_mut().remove(rel) {
            Some(b) => Ok(b),
            None => self.store.read(rel),
        }
    }

    /// One file, as the three versions say.
    fn one(
        &self,
        rel: &str,
        projects: &Path,
        busy: &BTreeSet<String>,
        base: &mut BTreeMap<String, Was>,
        there: &mut BTreeMap<String, String>,
        out: &mut Outcome,
    ) -> Result<()> {
        // (a file that cannot be read is not one taken out)
        let local = super::fsx::read_optional(projects.join(rel))?;
        let was = base.get(rel).cloned();
        let stamp = there.get(rel).cloned();
        let here_changed = local.as_ref().map(|b| fingerprint(b)) != was.as_ref().map(|w| w.hash);
        // a base with no stamp: a file kept here that is not there
        let was_there = was.as_ref().map(|w| w.stamp.as_str()).filter(|s| !s.is_empty());
        let there_changed = match (&stamp, was_there) {
            (Some(s), Some(w)) => s != w,
            (None, None) => false,
            _ => true,
        };
        let put =
            |bytes: &[u8], base: &mut BTreeMap<String, Was>, there: &mut BTreeMap<String, String>| -> Result<()> {
                let s = self.store.write(rel, bytes)?;
                there.insert(rel.to_string(), s.clone());
                base.insert(rel.to_string(), Was { hash: fingerprint(bytes), stamp: s });
                self.keep_base_text(rel, Some(bytes));
                Ok(())
            };
        let take = |bytes: &[u8], stamp: &str, base: &mut BTreeMap<String, Was>| -> Result<()> {
            write_atomic(&projects.join(rel), bytes)?;
            base.insert(rel.to_string(), Was { hash: fingerprint(bytes), stamp: stamp.to_string() });
            self.keep_base_text(rel, Some(bytes));
            Ok(())
        };
        match (here_changed, there_changed) {
            (false, false) => {}
            // keys gone here stay in the place as they are
            (true, false) if self.stay_there.borrow().contains(rel) => {}
            (true, false) => match &local {
                Some(b) => {
                    // The local file reserves its name. Only real remote files
                    // belong in there, since conflict recovery may read them.
                    self.sending.borrow_mut().push((rel.to_string(), b.clone()));
                    out.sent += 1;
                }
                None => {
                    if stamp.is_some() {
                        self.store.remove(rel)?;
                        there.remove(rel);
                        out.sent += 1;
                    }
                    base.remove(rel);
                    self.keep_base_text(rel, None);
                }
            },
            (false, true) => match &stamp {
                Some(s) => {
                    let bytes = self.fetch(rel)?;
                    match &local {
                        // emptied of its keys there: they stay here
                        Some(now) if is_env(rel) && guard::drops_keys(now, Some(&bytes)) => {
                            base.insert(rel.to_string(), Was { hash: fingerprint(now), stamp: s.clone() });
                            guard::kept_here(self.home, &[rel.to_string()], &self.store.place());
                        }
                        _ => {
                            take(&bytes, s, base)?;
                            out.got += 1;
                        }
                    }
                }
                // keys are never deleted here because they are gone there
                // (removed on another computer, or .env turned off there
                // and said before its marker came): kept, and not sent
                // again until changed
                None if self.stay_here.borrow().contains(rel) => {
                    let hash = local.as_ref().map(|b| fingerprint(b)).unwrap_or(0);
                    base.insert(rel.to_string(), Was { hash, stamp: String::new() });
                    guard::kept_here(self.home, &[rel.to_string()], &self.store.place());
                }
                None => {
                    if local.is_some() {
                        crate::sync::fsx::remove_gone(projects.join(rel))?;
                        remove_empty_dirs(projects, rel);
                        out.got += 1;
                    }
                    base.remove(rel);
                    self.keep_base_text(rel, None);
                }
            },
            (true, true) => {
                let theirs = match &stamp {
                    Some(_) => Some(self.fetch(rel)?),
                    None => None,
                };
                match (&local, &theirs) {
                    (Some(a), Some(b)) if a == b => {
                        let s = stamp.clone().unwrap_or_default();
                        base.insert(rel.to_string(), Was { hash: fingerprint(a), stamp: s });
                        self.keep_base_text(rel, Some(a));
                    }
                    // gone on one side, changed on the other: the change stays
                    (Some(a), None) => {
                        put(a, base, there)?;
                        out.sent += 1;
                    }
                    // keys emptied on one side are not joined away
                    (Some(a), Some(b)) if is_env(rel) && guard::drops_keys(a, Some(b)) => {
                        put(a, base, there)?;
                        out.sent += 1;
                    }
                    (Some(a), Some(b)) if is_env(rel) && guard::drops_keys(b, Some(a)) => {
                        take(b, stamp.as_deref().unwrap_or(""), base)?;
                        out.got += 1;
                    }
                    (None, Some(b)) => {
                        take(b, stamp.as_deref().unwrap_or(""), base)?;
                        out.got += 1;
                    }
                    (None, None) => {
                        base.remove(rel);
                        self.keep_base_text(rel, None);
                    }
                    (Some(a), Some(b)) => {
                        let was = self.base_text(rel);
                        let j = super::repo::joined(rel, was.as_deref(), a, b);
                        // (without a base, two memories put together, both
                        // sides' lines are what there is)
                        let joined = j.filter(|j| !j.lost && !(j.clash && was.is_some())).map(|j| {
                            out.renumbered.extend(super::repo::said(rel, &j.renumbered));
                            j.text.into_bytes()
                        });
                        match joined {
                            Some(j) => {
                                write_atomic(&projects.join(rel), &j)?;
                                put(&j, base, there)?;
                                out.sent += 1;
                                out.got += 1;
                            }
                            None => {
                                // this computer's stays; theirs beside it, on both sides
                                // (a sync that failed after it wrote the copy: that
                                // copy is taken again, not a second one made)
                                let (side, s) = match self.same_copy(rel, b, there)? {
                                    Some(c) => c,
                                    None => {
                                        let side = free_name(&conflict_name(rel), there, projects, busy)?;
                                        let s = self.store.write(&side, b)?;
                                        (side, s)
                                    }
                                };
                                write_atomic(&projects.join(&side), b)?;
                                base.insert(side.clone(), Was { hash: fingerprint(b), stamp: s.clone() });
                                there.insert(side.clone(), s);
                                put(a, base, there)?;
                                out.conflicts.push(side);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// A conflict copy of `rel` that is in the place with exactly `bytes`
    /// already (one an earlier sync wrote and then failed before it was
    /// recorded): its name and stamp. Nothing is lost by taking it, the
    /// same bytes are kept in it.
    fn same_copy(&self, rel: &str, bytes: &[u8], there: &BTreeMap<String, String>) -> Result<Option<(String, String)>> {
        let first = conflict_name(rel);
        let (stem, ext) = first.rsplit_once('.').unwrap_or((first.as_str(), ""));
        let mut name = first.clone();
        let mut i = 1;
        let projects = self.home.projects_dir();
        loop {
            let path = projects.join(&name);
            if let Some(stamp) = there.get(&name) {
                // A user may have edited this copy since the last sync.
                // Never undo that edit, even if its upload is still queued.
                if (!path.try_exists()? || std::fs::read(&path)? == bytes) && self.store.read(&name)? == bytes {
                    return Ok(Some((name, stamp.clone())));
                }
            } else if !path.try_exists()? {
                break;
            }
            i += 1;
            name = format!("{stem}-{i}.{ext}");
        }
        Ok(None)
    }

    /// Joining a place that already holds a memory: the first sync with
    /// no base joins both sides (a note both have keeps both sides' lines).
    pub fn restore(&self) -> Result<Outcome> {
        self.known_marker()?;
        let _ = crate::safe::remove(&self.manifest_path());
        let _ = crate::safe::remove_tree(&self.base_dir);
        // connected to on purpose: a note that the memory left is taken out
        if self.marker().is_some_and(|m| m.get("moved_to").is_some_and(|v| !v.is_null())) {
            self.mark(None)?;
        }
        self.sync()
    }

    // ---------- a memory found there: replaced, taken, removed ----------

    /// The memory's files there (not its marker, not pg's own).
    fn there_files(&self) -> Result<Vec<String>> {
        Ok(self
            .store
            .list()?
            .into_iter()
            .map(|l| l.rel)
            .filter(|r| {
                r != MARKER
                    && !r.starts_with(".paragma-probe")
                    && kept(r, false, true)
                    && !r.split('/').any(device_dir)
                    && self.config.goes(r)
            })
            .collect())
    }

    /// The memory there, whole: each file's path and bytes.
    pub fn read_all(&self) -> Result<Vec<(String, Vec<u8>)>> {
        self.known_marker()?;
        let mut out = Vec::new();
        for rel in self.there_files()? {
            let bytes = self.store.read(&rel)?;
            out.push((rel, bytes));
        }
        Ok(out)
    }

    /// There made what this computer's memory is (what was there only
    /// taken out), then synced as one.
    pub fn replace(&self) -> Result<Outcome> {
        self.known_marker()?;
        let projects = self.home.projects_dir();
        let here: BTreeSet<String> = self.local_files()?.into_iter().collect();
        let held = self.held();
        let there: BTreeSet<String> = self.there_files()?.into_iter().collect();
        let mut came = Vec::new();
        for rel in here.iter().filter(|r| is_env(r) && !there.contains(*r)) {
            came.extend(super::fsx::read_optional(projects.join(rel))?);
        }
        for rel in &there {
            // (keys this computer has no file for stay, as in a repository)
            if !here.contains(rel)
                && !held.contains(rel)
                && (!is_env(rel) || guard::moved(&self.store.read(rel)?, &mut came))
            {
                self.store.remove(rel)?;
            }
        }
        let mut sent = 0;
        for rel in &here {
            let Some(bytes) = super::fsx::read_optional(projects.join(rel))? else { continue };
            if self.store.read(rel).ok().as_deref() != Some(bytes.as_slice()) {
                self.store.write(rel, &bytes)?;
                sent += 1;
            }
        }
        self.mark(None)?;
        let mut out = self.restore()?;
        out.sent += sent;
        Ok(out)
    }

    /// This computer's memory made what is there.
    pub fn take(&self) -> Result<Outcome> {
        let files = self.read_all()?;
        let got = super::repo::take_files(self.home, &files, &self.local_files()?)?;
        let mut out = self.restore()?;
        out.got += got;
        Ok(out)
    }

    /// The memory's files and its marker taken out of there.
    pub fn remove_all(&self) -> Result<()> {
        for rel in self.there_files()? {
            self.store.remove(&rel)?;
        }
        self.store.remove(MARKER)
    }

    /// Leaves a note there that the memory moved, so other computers
    /// follow; with `remove`, the memory's files go from it.
    pub fn moved(&self, to: Value, remove: bool) -> Result<()> {
        if remove {
            for l in self.store.list()? {
                if l.rel != MARKER && !super::managed_area(&l.rel) {
                    self.store.remove(&l.rel)?;
                }
            }
        }
        self.mark(Some(to))
    }

    /// The connection works: a probe written, read back, taken out.
    pub fn probe(&self) -> Result<()> {
        let name = format!(".paragma-probe-{}", std::process::id());
        let bytes = format!("paragma {}", crate::output::now()).into_bytes();
        self.store.write(&name, &bytes)?;
        let back = self.store.read(&name)?;
        self.store.remove(&name)?;
        if back != bytes {
            bail!("a test file read back other than written in {}", self.store.place());
        }
        Ok(())
    }

    /// Every file that goes is there, byte for byte: what differs.
    pub fn verify(&self) -> Result<Vec<String>> {
        let projects = self.home.projects_dir();
        let mut wrong = Vec::new();
        let there: std::collections::HashSet<String> = self.store.list()?.into_iter().map(|l| l.rel).collect();
        let local = self.local_files()?;
        let total = local.len();
        for (i, rel) in local.into_iter().enumerate() {
            super::progress::set(self.home, "checking", i + 1, total);
            // a file taken out here meanwhile is not one that went wrong
            let Some(here) = super::fsx::read_optional(projects.join(&rel))? else { continue };
            if !there.contains(&rel) || self.store.read(&rel).ok().as_deref() != Some(here.as_slice()) {
                wrong.push(rel);
            }
        }
        Ok(wrong)
    }
}

/// A project's keys.
fn is_env(rel: &str) -> bool {
    super::repo::is_env(rel)
}

/// Notes and other text: their lines can be joined.
fn is_text(rel: &str) -> bool {
    rel.ends_with(".md") || is_env(rel) || rel.ends_with(".txt")
}

/// A conflict copy's name not taken yet.
fn free_name(name: &str, there: &BTreeMap<String, String>, projects: &Path, busy: &BTreeSet<String>) -> Result<String> {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut candidate = name.to_owned();
    for i in 2u64.. {
        if !there.contains_key(&candidate) && !busy.contains(&candidate) && !projects.join(&candidate).try_exists()? {
            return Ok(candidate);
        }
        candidate = format!("{stem}-{i}.{ext}");
    }
    bail!("no free conflict name for {name}")
}

/// The copies cloud programs make of a file two computers changed at once,
/// and the file each is of: new since the last sync, beside a file of the
/// same name. Told by their form, in any language: OneDrive adds
/// `-COMPUTERNAME`, Dropbox a date in parentheses, Google Drive `(1)`,
/// iCloud ` 2`.
fn client_copies(there: &BTreeMap<String, String>, base: &BTreeMap<String, Was>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for rel in there.keys() {
        if base.contains_key(rel) || rel.contains(".conflict.") {
            continue;
        }
        let (dir, name) = match rel.rsplit_once('/') {
            Some((d, n)) => (format!("{d}/"), n),
            None => (String::new(), rel.as_str()),
        };
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) => (s, format!(".{e}")),
            None => (name, String::new()),
        };
        let original = |s: &str| {
            let o = format!("{dir}{s}{ext}");
            (there.contains_key(&o) && o != *rel).then_some(o)
        };
        // Dropbox: "name (… 2026-01-02).md"; Google Drive: "name (1).md"
        if let Some(open) = stem.rfind(" (")
            && stem.ends_with(')')
        {
            let inside = &stem[open + 2..stem.len() - 1];
            let numbered = !inside.is_empty() && inside.chars().all(|c| c.is_ascii_digit());
            if (numbered || has_date(inside))
                && let Some(o) = original(&stem[..open])
            {
                out.push((rel.clone(), o));
                continue;
            }
        }
        // iCloud: "name 2.md"
        if let Some((s, n)) = stem.rsplit_once(' ')
            && !n.is_empty()
            && n.chars().all(|c| c.is_ascii_digit())
            && let Some(o) = original(s)
        {
            out.push((rel.clone(), o));
            continue;
        }
        // OneDrive: "name-COMPUTERNAME.md" (a computer's name: capitals, digits, -)
        if let Some(at) = stem.find('-') {
            for (i, _) in stem.match_indices('-').filter(|(i, _)| *i >= at) {
                let who = &stem[i + 1..];
                let computer = who.len() >= 2
                    && who.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-')
                    && who.chars().any(|c| c.is_ascii_uppercase());
                if computer && let Some(o) = original(&stem[..i]) {
                    out.push((rel.clone(), o));
                    break;
                }
            }
        }
    }
    out
}

/// "Ann's conflicted copy 2026-01-02" has a date in it.
fn has_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.windows(10).any(|w| {
        w[4] == b'-'
            && w[7] == b'-'
            && w[..4].iter().all(u8::is_ascii_digit)
            && w[5..7].iter().all(u8::is_ascii_digit)
            && w[8..].iter().all(u8::is_ascii_digit)
    })
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/sync/store.rs"]
mod tests;
