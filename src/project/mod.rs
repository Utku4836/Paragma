//! Projects on disk: each one is a folder of notes with its own `.pg/`
//! folder for the index and the state.
//!
//! ```text
//! ~/.paragma/projects/
//!   game-engine/
//!     project.md  rules.md  physics/collisions.md ...
//!     .pg/index.db  .pg/state.db  .pg/lock
//! ```

pub(crate) mod assets;
pub mod attach;
pub mod bridges;
pub mod env;
pub mod files;
pub mod items;
pub mod names;
pub mod personal;
pub mod plan;
pub mod publish;
pub mod scan;
pub mod skills;
pub(crate) mod snapshot;

pub use crate::safe::check_name;
use anyhow::Result;
use std::path::{Path, PathBuf};

/// Where Paragma keeps everything: $PARAGMA_HOME, else ~/.paragma.
pub struct Home {
    pub root: PathBuf,
}

impl Home {
    pub fn locate() -> Home {
        let root = match std::env::var_os("PARAGMA_HOME") {
            Some(p) if !p.is_empty() => PathBuf::from(p),
            _ => std::env::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".paragma"),
        };
        Home { root }
    }

    pub fn projects_dir(&self) -> PathBuf {
        self.root.join("projects")
    }

    /// Every project, by name.
    pub fn projects(&self) -> Vec<Project> {
        let mut out: Vec<Project> = std::fs::read_dir(self.projects_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| !n.starts_with('.'))
            .map(|name| self.project_at(&name))
            .collect();
        out.sort_by_key(|p| p.name.to_lowercase());
        out
    }

    /// The project called `name`: a folder right below projects/, nothing
    /// else.
    pub fn project(&self, name: &str) -> Option<Project> {
        if !crate::safe::is_child_name(name) {
            return None;
        }
        let p = self.project_at(name);
        p.dir.is_dir().then_some(p)
    }

    pub fn create_project(&self, name: &str) -> Result<Project> {
        let p = self.project_at(name);
        if self.project(name).is_none() {
            crate::safe::check_new_name(name)?;
            crate::safe::check_twin(&self.projects_dir(), name)?;
        }
        crate::safe::create_dir(&p.dir)?;
        crate::safe::create_dir(&p.meta_dir())?;
        env::create(&p)?;
        skills::ensure(&p);
        Ok(p)
    }

    fn project_at(&self, name: &str) -> Project {
        Project { name: name.to_string(), dir: self.projects_dir().join(name) }
    }
}

#[derive(Clone, Debug)]
pub struct Project {
    pub name: String,
    pub dir: PathBuf,
}

impl Project {
    /// The `.pg/` folder: index, state and the write lock.
    pub fn meta_dir(&self) -> PathBuf {
        self.dir.join(".pg")
    }

    pub fn index_path(&self) -> PathBuf {
        self.meta_dir().join("index.db")
    }

    pub fn state_path(&self) -> PathBuf {
        self.meta_dir().join("state.db")
    }

    /// A note's file from its path in the project ("physics/collisions"
    /// or "physics/collisions.md").
    pub fn note_file(&self, rel: &str) -> PathBuf {
        let rel = rel.trim_matches('/');
        let rel = if rel.ends_with(".md") { rel.to_string() } else { format!("{rel}.md") };
        self.dir.join(rel)
    }

    /// The path in the project of a file below its folder, with '/'.
    pub fn rel(&self, file: &Path) -> String {
        file.strip_prefix(&self.dir).unwrap_or(file).to_string_lossy().replace('\\', "/")
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/project/mod.rs"]
mod tests;
