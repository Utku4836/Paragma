//! pg link: the folders a project's code is in. `pg open` links the folder
//! it runs in; this lists the links, adds one elsewhere, takes one out or
//! moves the project to another folder.
//!
//! ```text
//! pg link                         the project's folders (and which are gone)
//! pg link ../shop-theme           link a folder (default: this one)
//! pg link ../shop-theme --replace link it, and take the project's other folders out
//! pg link --remove ../old         take a link out (default: this folder); --gone: every folder that is gone
//! pg link --with api              a bridge: this project hears api's notes, fixes and skills (--both: api hears it too)
//! pg link --without api           take the bridge down
//! ```

mod graph;

use super::{Context, NOT_FOUND, USAGE, fail};
use crate::state::links::{Links, folder_key};
use anyhow::Result;
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    /// A bridge: this project also hears another project's notes, fixes and skills, always as they are now
    #[arg(long, value_name = "PROJECT", conflicts_with_all = ["folder","replace","remove","gone","graph","without"])]
    with: Option<String>,
    /// Take the bridge to a project down
    #[arg(long, value_name = "PROJECT", conflicts_with_all = ["folder","replace","remove","gone","graph"])]
    without: Option<String>,
    /// With --with or --without: the other way too
    #[arg(long)]
    both: bool,
    /// Inspect this project's graph for a note ID
    #[arg(long, value_name = "ID", conflicts_with_all = ["folder","replace","remove","gone"])]
    graph: Option<String>,
    /// Explicitly record a directed graph relationship to this project record ID
    #[arg(long, requires_all = ["graph","relation"])]
    to: Option<String>,
    /// Type of the recorded graph relationship
    #[arg(long, requires = "to")]
    relation: Option<graph::Relation>,
    /// Remove just the selected relationship
    #[arg(long, requires = "relation")]
    unlink: bool,
    /// Include candidates inferred from similarity; never stored as confirmed links
    #[arg(long, requires = "graph", conflicts_with = "to")]
    suggestions: bool,
    /// Inspect only record relationships; excludes file cards and file targets
    #[arg(long, requires = "graph", conflicts_with_all = ["to","suggestions"], hide = true)]
    records_only: bool,
    /// The folder (default: the one you are in)
    folder: Option<PathBuf>,
    /// Link it and take the project's other folders out (the code moved)
    #[arg(long, conflicts_with = "remove")]
    replace: bool,
    /// Take the link out instead
    #[arg(long)]
    remove: bool,
    /// With --remove: every linked folder that no longer exists
    #[arg(long, requires = "remove", conflicts_with = "folder")]
    gone: bool,
}

impl Args {
    pub(super) fn needs_owner(&self) -> bool {
        self.graph.is_some() && !self.records_only
    }
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    let Some(project) = cx.project.as_ref() else {
        return Err(fail(USAGE, "which project? pg link <folder> -p <project> (projects: pg ls)"));
    };
    if let Some(other) = a.with.as_deref().or(a.without.as_deref()) {
        return bridge(cx, project, other, a.with.is_some(), a.both);
    }
    if a.both {
        return Err(fail(USAGE, "--both goes with --with <project> or --without <project>"));
    }
    if let Some(id) = &a.graph {
        return graph::run(cx, project, id, &a);
    }
    let name = project.name.as_str();
    let folder = match &a.folder {
        Some(f) => std::path::absolute(if f.is_absolute() { f.clone() } else { cx.cwd.join(f) })?,
        None => cx.cwd.clone(),
    };
    let links = Links::load(&cx.home);
    let mine = links.folders_of(name);

    if a.remove {
        let only: Vec<String> = if a.gone {
            mine.iter().filter(|f| !Path::new(f.as_str()).is_dir()).cloned().collect()
        } else {
            let key = folder_key(&folder);
            if !mine.contains(&key) {
                return Err(fail(
                    NOT_FOUND,
                    format!("{} is not linked to {name} (pg link lists its folders)", show(&key)),
                ));
            }
            vec![key]
        };
        let out = Links::unlink(&cx.home, name, Some(&only))?;
        if let Some(p) = cx.home.project(name) {
            let folders: Vec<std::path::PathBuf> = out.iter().map(std::path::PathBuf::from).collect();
            crate::project::publish::withdraw(&p, &folders);
        }
        if out.is_empty() {
            println!("ok nothing to take out: every folder of {name} is there");
        }
        for f in out {
            println!("ok {} is no longer linked to {name}", show(&f));
        }
        return list(cx, name);
    }

    if a.folder.is_none() && !a.replace {
        return list(cx, name);
    }
    if !folder.is_dir() {
        return Err(fail(NOT_FOUND, format!("no folder {}", folder.display())));
    }
    if a.replace {
        let others: Vec<String> = mine.iter().filter(|f| **f != folder_key(&folder)).cloned().collect();
        for f in Links::unlink(&cx.home, name, Some(&others))? {
            println!("ok {} is no longer linked to {name}", show(&f));
        }
    }
    Links::link(&cx.home, &folder, name)?;
    println!("ok {} linked to {name}: commands there know the project, its code is in the map", folder.display());
    if folder.starts_with(&cx.home.root) {
        println!(
            "note: this folder is inside the memory ({}): its files go to GitHub with the notes, and .md files in it count as notes; code is better kept outside and linked",
            cx.home.root.display()
        );
    }
    list(cx, name)
}

/// Builds or takes down a bridge, one way or both.
fn bridge(cx: &Context, project: &crate::project::Project, other: &str, on: bool, both: bool) -> Result<()> {
    use crate::project::bridges;
    let there = cx.home.project(other);
    if on && there.is_none() {
        return Err(fail(NOT_FOUND, format!("no project {other:?} (pg ls lists them)")));
    }
    if other == project.name {
        return Err(fail(USAGE, "a project hears itself already: name another one"));
    }
    let mut ways = vec![(project.clone(), other.to_string())];
    if let (true, Some(there)) = (both, there) {
        ways.push((there, project.name.clone()));
    }
    for (hears, heard) in ways {
        let changed = bridges::set(&hears, &heard, on)?;
        println!(
            "ok {}",
            match (on, changed) {
                (true, true) => format!("{} hears {heard} now: its notes come as {heard}:<id>", hears.name),
                (true, false) => format!("{} hears {heard} already", hears.name),
                (false, true) => format!("{} no longer hears {heard}", hears.name),
                (false, false) => format!("{} did not hear {heard}", hears.name),
            }
        );
    }
    Ok(())
}

/// The project's folders, each said to be there or gone, and its bridges.
fn list(cx: &Context, name: &str) -> Result<()> {
    if let Some(project) = cx.home.project(name) {
        use crate::project::bridges;
        let heard: Vec<String> = bridges::heard(&cx.home, &project).into_iter().map(|p| p.name).collect();
        if !heard.is_empty() {
            println!("{name} hears: {}", heard.join(", "));
        }
        let hearing = bridges::hearing(&cx.home, &project);
        if !hearing.is_empty() {
            println!("heard by: {}", hearing.join(", "));
        }
    }
    let folders = Links::load(&cx.home).folders_of(name);
    if folders.is_empty() {
        println!("{name} has no folder linked: pg link <folder> (or pg open {name} in it)");
        return Ok(());
    }
    println!("folders of {name}:");
    let mut gone = 0;
    for f in &folders {
        let there = Path::new(f.as_str()).is_dir();
        gone += usize::from(!there);
        println!("  {}{}", show(f), if there { "" } else { "  (gone)" });
    }
    if gone > 0 {
        println!("take the gone ones out: pg link --remove --gone");
    }
    Ok(())
}

/// A folder key as people write it on this system.
fn show(key: &str) -> String {
    if cfg!(windows) { key.replace('/', "\\") } else { key.to_string() }
}
