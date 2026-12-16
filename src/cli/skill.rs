//! pg skill: the instructions for agents. Without a name, Paragma's core
//! (what pg setup writes), its skills and the project's own skills; with a
//! name, that skill: Paragma's (coding, projects, knowledge, maintenance) or one of the
//! project's (`<project>-skills/`, by its name or path).

use super::{Context, NOT_FOUND, fail};
use crate::skills;
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {
    /// coding, projects, knowledge or maintenance; or one of the project's own skills (its name or path)
    name: Option<String>,
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    skills::write_copies(&cx.home)?;
    let Some(name) = a.name else {
        print!("{}", skills::CORE);
        let dir = cx.home.root.join("skills").to_string_lossy().replace('\\', "/");
        println!("\nParagma's skills (copies in {dir}/paragma-<name>/SKILL.md):");
        for (name, text) in skills::SKILLS {
            let about = text.lines().find_map(|l| l.strip_prefix("description: ")).unwrap_or("");
            println!("  pg skill {name}  {about}");
        }
        if let Some(project) = &cx.project {
            let own = crate::project::skills::list(project);
            println!(
                "\n{}'s own skills ({}, in {}/):",
                project.name,
                own.len(),
                crate::project::skills::folder(project)
            );
            if own.is_empty() {
                println!(
                    "  none yet: a lesson worth keeping (an error that comes back, the way this project must be done): pg write {}/<topic>/<name> \"...\"",
                    crate::project::skills::folder(project)
                );
            }
            for s in own {
                println!("  {}  {}", s.path, crate::output::one_line(&s.about, 80));
            }
        }
        return Ok(());
    };
    if let Some((_, text)) = skills::SKILLS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name.trim())) {
        // without the front matter: that is for agents' skill folders
        let body = text.split_once("\n---\n").map(|(_, b)| b).unwrap_or(text);
        print!("{}", body.trim_start());
        return Ok(());
    }
    let own = cx.project.as_ref().map(|p| (p, crate::project::skills::named(p, &name)));
    match own {
        Some((project, found)) if found.len() == 1 => {
            let text = crate::project::files::read_text(&project.dir.join(format!("{}.md", found[0].path)))?;
            println!("[skill] {}", found[0].path);
            super::read::read_by_path(project, &found[0].path);
            print!("{}", text.trim_start());
            if !text.ends_with('\n') {
                println!();
            }
            Ok(())
        }
        Some((_, found)) if found.len() > 1 => {
            let paths: Vec<&str> = found.iter().map(|s| s.path.as_str()).collect();
            Err(fail(NOT_FOUND, format!("{} skills named {name:?}: {} (give its path)", found.len(), paths.join(", "))))
        }
        _ => {
            let names: Vec<&str> = skills::SKILLS.iter().map(|(n, _)| *n).collect();
            Err(fail(
                NOT_FOUND,
                format!("no skill {name:?} (Paragma's: {}; the project's: pg skill)", names.join(", ")),
            ))
        }
    }
}
