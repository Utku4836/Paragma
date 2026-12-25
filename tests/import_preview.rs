//! Public `pg setup --import` preview: every shown line belongs to its visible source.
use std::{fs, path::PathBuf, process::Command};
use tempfile::TempDir;

struct Project(TempDir);
impl Project {
    fn new() -> Self {
        let p = Self(tempfile::tempdir().unwrap());
        for name in ["orchard", "home", "temp"] {
            fs::create_dir(p.0.path().join(name)).unwrap();
        }
        p.pg(&["open", "orchard"]);
        p
    }

    fn cwd(&self) -> PathBuf {
        self.0.path().join("orchard")
    }

    fn pg(&self, args: &[&str]) -> String {
        self.pg_with_config(args, None)
    }

    fn pg_with_config(&self, args: &[&str], claude_config: Option<&std::path::Path>) -> String {
        let mut c = Command::new(env!("CARGO_BIN_EXE_pg"));
        c.env_clear();
        for key in ["PATH", "SystemRoot", "WINDIR", "ComSpec", "PATHEXT"] {
            if let Some(v) = std::env::var_os(key) {
                c.env(key, v);
            }
        }
        for (key, dir) in [
            ("HOME", "home"),
            ("USERPROFILE", "home"),
            ("XDG_CONFIG_HOME", "home"),
            ("TMPDIR", "temp"),
            ("TMP", "temp"),
            ("TEMP", "temp"),
            ("PARAGMA_HOME", "memory"),
        ] {
            c.env(key, self.0.path().join(dir));
        }
        if let Some(config) = claude_config {
            c.env("CLAUDE_CONFIG_DIR", config);
        }
        let out = c
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_VECTORS", "off")
            .args(args)
            .current_dir(self.cwd())
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }
}

#[test]
fn headings_and_their_first_lines_share_budget_boundaries() {
    let project = Project::new();
    let book = project.cwd().join("book");
    fs::create_dir(&book).unwrap();
    fs::write(book.join("a.md"), "Keep the blue switch off.\n").unwrap();
    let second = "b-source-with-a-deliberately-long-title.md";
    fs::write(book.join(second), "Use oak beams.\n").unwrap();
    let record = project.0.path().join("memory/projects/orchard/project.md");
    let before = fs::read(&record).unwrap();
    let a = "a.md:\n- Keep the blue switch off.\n";
    let both = format!("{a}{second}:\n- Use oak beams.\n");
    for (budget, want) in [
        (9, "+2 more: --budget 18\n".into()),
        (10, format!("{a}+1 more: --budget 20\n")),
        (16, format!("{a}+1 more: --budget 32\n")),
        (24, format!("{a}+1 more: --budget 48\n")),
        (28, both.clone()),
        (256, both),
    ] {
        let out = project.pg(&["--budget", &budget.to_string(), "setup", "--import", "book"]);
        let (summary, rows) = out.split_once('\n').unwrap();
        assert!(summary.starts_with(&format!("2 of 2 lines in a.md, {second} not in memory yet.")), "{out}");
        assert_eq!(rows, want, "budget={budget}");
    }
    assert_eq!(fs::read(record).unwrap(), before);
}

#[test]
fn colliding_auto_discovered_sources_remain_distinct() {
    let project = Project::new();
    fs::create_dir_all(project.cwd().join(".claude")).unwrap();
    fs::write(project.cwd().join(".claude/CLAUDE.md"), "Use oak beams.\n").unwrap();
    let preview = || project.pg(&["--budget", "256", "setup", "--import"]);
    // Keep the old short label if the only remaining readable source has no collision.
    let single = preview();
    assert!(single.ends_with("\nCLAUDE.md:\n- Use oak beams.\n"), "{single}");
    fs::write(project.cwd().join("CLAUDE.md"), "Keep the blue switch off.\n").unwrap();
    let two = preview();
    assert!(two.starts_with("2 of 2 lines in CLAUDE.md, .claude/CLAUDE.md not in memory yet."), "{two}");
    assert!(
        two.ends_with("\nCLAUDE.md:\n- Keep the blue switch off.\n.claude/CLAUDE.md:\n- Use oak beams.\n"),
        "{two}"
    );
}

#[cfg(unix)]
#[test]
fn auto_discovered_home_memory_keeps_its_own_label_without_exposing_the_home_path() {
    let p = Project::new();
    let cwd = p.cwd().canonicalize().unwrap();
    let home = p.0.path().join("home");
    let folder: String =
        cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let memory = home.join(".claude/projects").join(folder).join("memory");
    fs::create_dir_all(&memory).unwrap();
    fs::create_dir_all(cwd.join(".claude")).unwrap();
    fs::write(cwd.join("CLAUDE.md"), "Keep the blue switch off.\n").unwrap();
    fs::write(cwd.join(".claude/CLAUDE.md"), "Use oak beams.\n").unwrap();
    fs::write(memory.join("CLAUDE.md"), "Keep the blue switch off.\nLeave the north gate open.\n").unwrap();
    let out = p.pg(&["--budget", "256", "setup", "--import"]);
    let (summary, rows) = out.split_once('\n').unwrap();
    assert!(
        summary.starts_with("3 of 3 lines in CLAUDE.md, .claude/CLAUDE.md, agent memory/CLAUDE.md not in memory yet."),
        "{out}"
    );
    assert_eq!(
        rows,
        concat!(
            "CLAUDE.md:\n- Keep the blue switch off.\n",
            ".claude/CLAUDE.md:\n- Use oak beams.\n",
            "agent memory/CLAUDE.md:\n- Leave the north gate open.\n",
        )
    );
    assert!(!out.contains(home.to_str().unwrap()));
}

#[cfg(unix)]
#[test]
fn custom_claude_config_preserves_colliding_source_labels_and_does_not_fall_back_to_default() {
    let p = Project::new();
    let cwd = p.cwd().canonicalize().unwrap();
    let config = p.0.path().join("claude-profile");
    let folder: String =
        cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let default = p.0.path().join("home/.claude/projects").join(&folder).join("memory");
    let custom = config.join("projects").join(folder).join("memory");
    fs::create_dir_all(&default).unwrap();
    fs::create_dir_all(&custom).unwrap();
    fs::write(default.join("CLAUDE.md"), "Ignore the east gate.\n").unwrap();
    fs::write(custom.join("CLAUDE.md"), "Leave the north gate open.\n").unwrap();
    fs::write(cwd.join("CLAUDE.md"), "Keep the blue switch off.\n").unwrap();
    let out = p.pg_with_config(&["--budget", "256", "setup", "--import"], Some(&config));
    let (summary, rows) = out.split_once('\n').unwrap();
    assert!(summary.starts_with("2 of 2 lines in CLAUDE.md, agent memory/CLAUDE.md not in memory yet."), "{out}");
    assert_eq!(
        rows,
        concat!("CLAUDE.md:\n- Keep the blue switch off.\n", "agent memory/CLAUDE.md:\n- Leave the north gate open.\n",)
    );
    assert!(!out.contains("Ignore the east gate."));
    assert!(!out.contains(config.to_str().unwrap()));
}
