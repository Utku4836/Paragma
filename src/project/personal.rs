//! Private owner-local User memory. The detached legacy snapshot is only
//! read until a User manifest exists; project commands do not use this store.

use super::{Home, files};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs::File, io::Read, path::Path};
use unicode_normalization::UnicodeNormalization;

const MAGIC: &str = "<!-- paragma:personal 1 -->";
const BODY: &str = "# Personal Brain\n\n```json\n";
const END: &str = "\n```\n";
const MAX_LEGACY_FILE: u64 = 1024 * 1024;
// A legacy JSON record needs well over 32 bytes just for its field names,
// so no admissible 1 MiB legacy file can reach this bound.
const MAX_RECORDS: usize = 32_768;
pub const DEFAULT_CATEGORY: &str = "General";
mod store;
pub(crate) use store::StoreStamp;

fn default_name() -> String {
    "User".into()
}

#[derive(Clone, Copy, Debug, clap::ValueEnum, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Stated,
    Inferred,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stated => "stated by the user",
            Self::Inferred => "agent inference",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preference {
    pub id: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub category: String,
    pub tags: Vec<String>,
    pub origin: Origin,
    pub source: String,
    pub reason: Option<String>,
    pub example: Option<String>,
    pub created: i64,
    pub updated: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Personal {
    next: u64,
    pub records: Vec<Preference>,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
    #[serde(skip, default = "default_name")]
    pub display_name: String,
    #[serde(skip)]
    pub cue: String,
}

impl Default for Personal {
    fn default() -> Self {
        Self {
            next: 1,
            records: Vec::new(),
            categories: vec![DEFAULT_CATEGORY.into()],
            tags: Vec::new(),
            display_name: default_name(),
            cue: String::new(),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Label {
    Category,
    Tag,
}

fn path(home: &Home) -> std::path::PathBuf {
    home.root.join("preferences.md")
}

/// Distinguish Paragma-owned storage from the checkout source tree. Internal
/// project readers separately use the narrower owner-file boundary.
#[derive(Clone)]
pub(crate) struct ProjectBoundary {
    root: std::path::PathBuf,
    resolved_root: Option<std::path::PathBuf>,
    user_root: Option<std::path::PathBuf>,
    #[cfg(unix)]
    identity: Option<(u64, u64)>,
}

impl ProjectBoundary {
    pub(crate) fn new(root: &Path) -> Self {
        let resolved_root = root.canonicalize().ok();
        let user_root = root
            .join("user")
            .canonicalize()
            .ok()
            .filter(|path| resolved_root.as_ref().is_some_and(|home| path.starts_with(home)));
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            std::fs::symlink_metadata(root.join("preferences.md"))
                .ok()
                .filter(|m| m.is_file())
                .map(|m| (m.dev(), m.ino()))
        };
        Self {
            root: root.to_path_buf(),
            resolved_root,
            user_root,
            #[cfg(unix)]
            identity,
        }
    }

    pub(crate) fn for_project(dir: &Path) -> Option<Self> {
        let projects = dir.parent()?;
        if projects.file_name()? != "projects" {
            return None;
        }
        projects.parent().map(Self::new)
    }

    /// Whether a checkout path belongs to the active data tree (or could
    /// not be resolved safely). A missing tracked file is checked using its
    /// first real ancestor so ordinary deleted source history still works.
    pub(crate) fn data_path(&self, path: &Path) -> bool {
        self.data_location(path).unwrap_or(true)
    }

    pub(crate) fn data_location(&self, path: &Path) -> Option<bool> {
        let root = self.resolved_root.as_ref()?;
        let mut last = path;
        let actual = loop {
            match last.canonicalize() {
                Ok(value) => break value,
                Err(e)
                    if e.kind() == std::io::ErrorKind::NotFound
                        && std::fs::symlink_metadata(last).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                {
                    last = last.parent().filter(|p| !p.as_os_str().is_empty())?;
                }
                Err(_) => return None,
            }
        };
        if actual.starts_with(root) || path.starts_with(root) || path.starts_with(&self.root) {
            return Some(true);
        }
        #[cfg(windows)]
        {
            // Canonical Win32 paths may retain differences in letter case.
            // Compare at component boundaries, never by a string prefix.
            let mut a = actual.components();
            if root.components().all(|r| {
                a.next().is_some_and(|c| {
                    c.as_os_str().to_string_lossy().to_uppercase() == r.as_os_str().to_string_lossy().to_uppercase()
                })
            }) {
                return Some(true);
            }
        }
        #[cfg(target_os = "macos")]
        {
            // APFS may be configured case-insensitive. Compare directory
            // identity as well rather than guessing one folding policy.
            use std::os::unix::fs::MetadataExt;
            let root_meta = std::fs::metadata(root).ok()?;
            for parent in actual.ancestors() {
                let meta = std::fs::metadata(parent).ok()?;
                if meta.dev() == root_meta.dev() && meta.ino() == root_meta.ino() {
                    return Some(true);
                }
            }
        }
        Some(false)
    }

    pub(crate) fn excludes_checkout(&self, file: &Path) -> bool {
        self.data_path(file) || std::fs::symlink_metadata(file).is_ok_and(|m| self.same_owner_file(&m))
    }

    /// Only a local cache key: moving the data home invalidates its derived
    /// checkout index even when the index files moved with it.
    pub(crate) fn source_scope_key(&self) -> String {
        let root = self.resolved_root.as_ref().unwrap_or(&self.root);
        files::digest(root.as_os_str().as_encoded_bytes())
    }

    fn reserved(&self, file: &Path) -> bool {
        if self.in_user_store(file) {
            return true;
        }
        let Some(name) = file.file_name().and_then(|n| n.to_str()) else { return false };
        #[cfg(windows)]
        let normalized = name.to_ascii_lowercase();
        #[cfg(windows)]
        let name = normalized.as_str();
        if name != "preferences.md" && !(name.starts_with(".preferences.md.") && name.ends_with(".tmp")) {
            return false;
        }
        file.parent().is_some_and(|parent| {
            parent == self.root
                || self
                    .resolved_root
                    .as_ref()
                    .is_some_and(|root| parent == root || parent.canonicalize().is_ok_and(|present| present == *root))
        })
    }

    fn in_user_store(&self, file: &Path) -> bool {
        if file.starts_with(self.root.join("user")) {
            return true;
        }
        let Some(root) = self.resolved_root.as_ref() else { return false };
        let inside = |value: &Path| {
            let Ok(rel) = value.strip_prefix(root) else { return false };
            rel.iter().next().is_some_and(|first| {
                first.to_str().is_some_and(|s| {
                    #[cfg(any(windows, target_os = "macos"))]
                    {
                        s.eq_ignore_ascii_case("user")
                    }
                    #[cfg(not(any(windows, target_os = "macos")))]
                    {
                        s == "user"
                    }
                })
            })
        };
        if inside(file) {
            return true;
        }
        // Reuse the resolved scope for explicit paths through links, but
        // do not add canonical lookups to ordinary reads on an empty profile.
        self.user_root
            .as_ref()
            .is_some_and(|user| file.canonicalize().is_ok_and(|actual| actual.starts_with(user) || inside(&actual)))
    }

    pub(crate) fn excludes(&self, file: &Path) -> bool {
        if self.reserved(file) {
            return true;
        }
        std::fs::symlink_metadata(file).is_ok_and(|meta| self.excludes_with_metadata(file, &meta))
    }

    pub(crate) fn excludes_with_metadata(&self, file: &Path, meta: &std::fs::Metadata) -> bool {
        self.reserved(file)
            || (meta.is_symlink() && file.canonicalize().is_ok_and(|actual| self.reserved(&actual)))
            || self.same_owner_file(meta)
    }

    fn same_owner_file(&self, meta: &std::fs::Metadata) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            meta.is_file() && meta.nlink() > 1 && self.identity == Some((meta.dev(), meta.ino()))
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            false
        }
    }
}

pub fn fold(s: &str) -> String {
    s.trim().nfkc().flat_map(char::to_lowercase).collect()
}

fn regular(path: &Path) -> Result<Option<(File, u64)>> {
    let m = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("read preferences.md metadata"),
    };
    ensure!(m.is_file(), "preferences.md is not a regular file");
    ensure!(m.len() <= MAX_LEGACY_FILE, "preferences.md exceeds the 1 MiB limit");
    let file = File::open(path).context("open preferences.md")?;
    let now = file.metadata()?;
    ensure!(now.is_file() && now.len() <= MAX_LEGACY_FILE, "preferences.md is not a bounded regular file");
    Ok(Some((file, now.len())))
}

fn raw(home: &Home) -> Result<Option<String>> {
    let Some((file, _)) = regular(&path(home))? else { return Ok(None) };
    let mut text = String::new();
    file.take(MAX_LEGACY_FILE + 1).read_to_string(&mut text).context("read UTF-8 preferences.md")?;
    ensure!(text.len() as u64 <= MAX_LEGACY_FILE, "preferences.md exceeds the 1 MiB limit");
    Ok(Some(text))
}

impl Personal {
    fn decode(text: Option<&str>) -> Result<Self> {
        let Some(text) = text else { return Ok(Self::default()) };
        if !text.starts_with("<!-- paragma:personal") {
            return Ok(Self { cue: text.into(), ..Self::default() });
        }
        // Editors may normalize line endings. Do not normalize the cue
        // itself, whose original bytes are escaped on a single JSON line.
        let normalized = text.replace("\r\n", "\n");
        let (header, tail) = normalized.split_once('\n').context("incomplete Personal Brain header")?;
        ensure!(header == MAGIC, "unknown Personal Brain file format");
        let (cue, tail) = tail.split_once('\n').context("missing shared cue")?;
        let body = tail.strip_prefix(BODY).and_then(|t| t.strip_suffix(END)).context("invalid Personal Brain block")?;
        let mut this: Self = serde_json::from_str(body).context("invalid Personal Brain records")?;
        this.cue = serde_json::from_str(cue).context("invalid shared cue")?;
        this.validate()?;
        Ok(this)
    }

    pub(crate) fn store_stamp(home: &Home) -> Option<StoreStamp> {
        store::stamp(home)
    }

    pub fn load(home: &Home) -> Result<Self> {
        store::load(home)
    }

    pub fn read_note(home: &Home, id: u64) -> Result<Preference> {
        store::read_note(home, id)
    }

    pub fn change<T>(home: &Home, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        store::change(home, change)
    }

    pub fn rename(&mut self, name: &str) -> Result<()> {
        let name = name.trim();
        display_label(name)?;
        self.display_name = name.into();
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        display_label(&self.display_name)?;
        for names in [&self.categories, &self.tags] {
            ensure!(names.len() <= 256, "too many labels");
            let mut keys = HashSet::new();
            for name in names {
                label(name)?;
                ensure!(keys.insert(fold(name)), "a User label is duplicated");
            }
        }
        let categories: HashSet<_> = self.categories.iter().map(String::as_str).collect();
        let tags: HashSet<_> = self.tags.iter().map(String::as_str).collect();
        let mut ids = HashSet::new();
        ensure!(
            self.records.len() <= MAX_RECORDS && self.cue.len() as u64 <= MAX_LEGACY_FILE,
            "User memory is over its limit"
        );
        ensure!(self.next > 0, "invalid next preference ID");
        for r in &self.records {
            ensure!(r.id > 0 && r.id < self.next && ids.insert(r.id), "invalid or duplicate preference ID");
            ensure!(categories.contains(r.category.as_str()), "unknown record category");
            ensure!(
                r.tags.len() <= 32
                    && r.tags.iter().all(|t| tags.contains(t.as_str()))
                    && r.tags.iter().collect::<HashSet<_>>().len() == r.tags.len(),
                "unknown or duplicate record tag"
            );
            field(&r.text, 4096, "text")?;
            if let Some(title) = &r.title {
                ensure!(
                    !title.trim().is_empty() && title.len() <= 180 && !title.chars().any(char::is_control),
                    "User title must be a single line of at most 180 bytes"
                );
            }
            field(&r.source, 400, "source")?;
            for v in [&r.example, &r.reason].into_iter().flatten() {
                field(v, 4096, "reason or example")?;
            }
            ensure!(r.created > 0 && r.updated >= r.created, "invalid preference dates");
        }
        Ok(())
    }

    pub fn add(&mut self, mut record: Preference) -> Result<u64> {
        record.id = self.next;
        self.next = self.next.checked_add(1).context("no further preference IDs")?;
        self.records.push(record);
        Ok(self.next - 1)
    }

    // Compute the exact local representation without changing labels or notes.
    // A replay after the manifest commit can compare this projection while
    // the same User lock is held, even if its replica receipt was not saved.
    pub(crate) fn project_synced(&self, mut record: Preference) -> Result<Preference> {
        ensure!(record.id > 0, "invalid owner record ID");
        record.category = self.resolve(Label::Category, &record.category).or_else(|_| label(&record.category))?;
        for tag in &mut record.tags {
            *tag = self.resolve(Label::Tag, tag).or_else(|_| label(tag))?;
        }
        Ok(record)
    }

    // The opted-in owner replica calls this only under the existing User
    // lock, after comparing the last committed local bytes of this exact ID.
    pub(crate) fn adopt_synced(&mut self, record: Preference) -> Result<()> {
        let record = self.project_synced(record)?;
        if !self.categories.contains(&record.category) {
            self.add_label(Label::Category, &record.category)?;
        }
        for tag in &record.tags {
            if !self.tags.contains(tag) {
                self.add_label(Label::Tag, tag)?;
            }
        }
        self.next = self.next.max(record.id.checked_add(1).context("owner record ID exhausted")?);
        if let Some(old) = self.records.iter_mut().find(|p| p.id == record.id) {
            *old = record;
        } else {
            self.records.push(record);
        }
        self.validate()
    }

    pub fn get(&self, id: u64) -> Result<&Preference> {
        self.records.iter().find(|r| r.id == id).with_context(|| format!("no preference p{id}"))
    }

    pub fn get_mut(&mut self, id: u64) -> Result<&mut Preference> {
        self.records.iter_mut().find(|r| r.id == id).with_context(|| format!("no preference p{id}"))
    }

    pub fn remove(&mut self, id: u64) -> Result<()> {
        self.get(id)?;
        self.records.retain(|r| r.id != id);
        Ok(())
    }

    pub fn labels(&self, axis: Label) -> &[String] {
        match axis {
            Label::Category => &self.categories,
            Label::Tag => &self.tags,
        }
    }

    fn labels_mut(&mut self, axis: Label) -> &mut Vec<String> {
        match axis {
            Label::Category => &mut self.categories,
            Label::Tag => &mut self.tags,
        }
    }

    pub fn resolve(&self, axis: Label, name: &str) -> Result<String> {
        let key = fold(name);
        self.labels(axis).iter().find(|n| fold(n) == key).cloned().context("no such label")
    }

    pub fn add_label(&mut self, axis: Label, name: &str) -> Result<String> {
        let name = label(name)?;
        ensure!(self.resolve(axis, &name).is_err(), "that label already exists");
        self.labels_mut(axis).push(name.clone());
        Ok(name)
    }

    pub fn tags_for(&self, names: &[String]) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for name in names {
            let tag = self.resolve(Label::Tag, name)?;
            if !out.contains(&tag) {
                out.push(tag);
            }
        }
        Ok(out)
    }

    pub fn reassign_label(&mut self, axis: Label, old: &str, new: &str, merge: bool) -> Result<usize> {
        let old = self.resolve(axis, old)?;
        let new = if merge {
            let to = self.resolve(axis, new)?;
            ensure!(old != to, "select two different labels to merge");
            to
        } else {
            let to = label(new)?;
            if let Ok(existing) = self.resolve(axis, &to) {
                ensure!(existing == old, "that label already exists; use merge");
            }
            to
        };
        let labels = self.labels_mut(axis);
        if merge {
            labels.retain(|n| n != &old);
        } else if let Some(it) = labels.iter_mut().find(|n| **n == old) {
            *it = new.clone();
        }
        Ok(self.replace_label(axis, &old, Some(&new)))
    }

    pub fn remove_label(&mut self, axis: Label, name: &str) -> Result<usize> {
        let old = self.resolve(axis, name)?;
        if matches!(axis, Label::Category) {
            ensure!(
                self.records.iter().all(|r| r.category != old),
                "move these preferences or merge the category before removing it"
            );
        }
        self.labels_mut(axis).retain(|n| n != &old);
        Ok(self.replace_label(axis, &old, None))
    }

    fn replace_label(&mut self, axis: Label, old: &str, new: Option<&str>) -> usize {
        let mut count = 0;
        for r in &mut self.records {
            let changed = match axis {
                Label::Category if r.category == old => {
                    if let Some(new) = new {
                        r.category = new.into();
                    }
                    true
                }
                Label::Tag if r.tags.iter().any(|t| t == old) => {
                    r.tags.retain(|t| t != old);
                    if let Some(new) = new
                        && !r.tags.iter().any(|t| t == new)
                    {
                        r.tags.push(new.into());
                    }
                    true
                }
                _ => false,
            };
            if changed {
                r.updated = crate::output::now().max(r.updated);
                count += 1;
            }
        }
        count
    }
}

fn display_label(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.chars().count() <= 40
            && name.chars().all(|c| c.is_alphanumeric() || " ._'’-".contains(c)),
        "User display name needs 1 to 40 letters, numbers, spaces or simple punctuation"
    );
    Ok(())
}

fn label(value: &str) -> Result<String> {
    let value = value.trim();
    ensure!(
        !value.is_empty() && value.chars().count() <= 64 && !value.chars().any(char::is_control),
        "labels contain 1 to 64 characters and no control characters"
    );
    Ok(value.into())
}

fn field(value: &str, max: usize, name: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty()
            && value.len() <= max
            && !value.chars().any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')),
        "invalid {name}: use nonempty text up to {max} UTF-8 bytes"
    );
    Ok(())
}
