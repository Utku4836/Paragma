//! The one thing a hook stops: a key's value on its way into the code or a
//! commit. The agent hears which key and where, never the value. What
//! cannot be looked at is let through: the guard fails open, like every
//! hook.

use crate::project::env::Secret;
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Shorter values ("true", "8080") are in code for other reasons.
const LONG_ENOUGH: usize = 8;
/// New files looked into before a commit, and the largest of them.
const NEW_FILES: usize = 500;
const NEW_BYTES: u64 = 1024 * 1024;

fn worth_guarding(keys: &[Secret]) -> Vec<&Secret> {
    keys.iter().filter(|s| s.value.trim().chars().count() >= LONG_ENOUGH && !plain(&s.value)).collect()
}

/// A value of an env file that is no secret: an address without a password,
/// a path, a plain word.
fn plain(value: &str) -> bool {
    let v = value.trim();
    let address = ["http://", "https://", "/", "./", "~/"].iter().any(|p| v.starts_with(p)) && !v.contains('@');
    address || v.chars().all(|c| c.is_ascii_alphabetic()) && v.len() < 16
}

/// Whether a file is one keys belong in.
fn env_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name == ".env" || name.starts_with(".env.") && !name.contains("example") || name.ends_with(".env")
}

/// What an edit puts into its file, by file.
fn put_in(tool: &str, input: &Value) -> Vec<(String, String)> {
    let file = |v: &Value| v["file_path"].as_str().or(v["notebook_path"].as_str()).unwrap_or("").to_string();
    match tool {
        "Write" => vec![(file(input), input["content"].as_str().unwrap_or("").into())],
        "Edit" => vec![(file(input), input["new_string"].as_str().unwrap_or("").into())],
        "NotebookEdit" => vec![(file(input), input["new_source"].as_str().unwrap_or("").into())],
        "MultiEdit" => {
            let new = input["edits"].as_array().into_iter().flatten().filter_map(|e| e["new_string"].as_str());
            vec![(file(input), new.collect::<Vec<_>>().join("\n"))]
        }
        "apply_patch" => {
            let patch = input["command"].as_str().or(input["input"].as_str()).unwrap_or("");
            let mut out: Vec<(String, String)> = Vec::new();
            for line in patch.lines() {
                if let Some(name) = ["*** Add File: ", "*** Update File: "].iter().find_map(|p| line.strip_prefix(p)) {
                    out.push((name.trim().into(), String::new()));
                } else if let (Some(added), Some((_, text))) = (line.strip_prefix('+'), out.last_mut()) {
                    text.push_str(added);
                    text.push('\n');
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// Why this tool may not run, if it carries a key where it does not belong.
pub fn stops(tool: &str, input: &Value, keys: &[Secret], cwd: &Path) -> Option<String> {
    let keys = worth_guarding(keys);
    if keys.is_empty() {
        return None;
    }
    if tool == "Bash" {
        let command = input["command"].as_str().unwrap_or("");
        return commits(command).then(|| in_commit(command, &keys, cwd)).flatten();
    }
    for (file, text) in put_in(tool, input) {
        if env_file(&file) {
            continue;
        }
        if let Some(k) = keys.iter().find(|k| text.contains(k.value.trim())) {
            return Some(format!(
                "Paragma: this would write the value of ${} into {file}. Read it from the environment there instead \
                 (pg run gives it to a command that names ${}).",
                k.name, k.name
            ));
        }
    }
    None
}

/// Whether a command line makes a commit.
fn commits(command: &str) -> bool {
    let words: Vec<&str> = command.split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(')).collect();
    words.iter().enumerate().any(|(i, w)| {
        w.rsplit('/').next() == Some("git")
            && words[i + 1..].iter().filter(|w| !w.is_empty()).take(8).any(|w| *w == "commit")
    })
}

/// A key in what the commit would take in: what is staged, and what the same
/// line adds or commits straight from the files, in every checkout it names.
fn in_commit(command: &str, keys: &[&Secret], cwd: &Path) -> Option<String> {
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')'))
        .map(|w| w.trim_matches(['"', '\'']))
        .filter(|w| !w.is_empty())
        .collect();
    // where each commit of the line is made
    let (mut here, mut places) = (cwd.to_path_buf(), Vec::new());
    for (i, w) in words.iter().enumerate() {
        match *w {
            "cd" => here = words.get(i + 1).map_or(here.clone(), |to| here.join(to)),
            "commit" => {
                let git = words[..i].iter().rposition(|w| w.rsplit('/').next() == Some("git")).unwrap_or(i);
                let there = words[git..i].windows(2).find(|p| p[0] == "-C").map(|p| here.join(p[1]));
                places.push(there.unwrap_or_else(|| here.clone()));
            }
            _ => {}
        }
    }
    let (key, file, line) = places.iter().find_map(|place| in_checkout(place, &words, keys))?;
    Some(format!(
        "Paragma: this commit would hold the value of ${key} ({file}:{line}). Take it out and read it from the \
         environment, then commit."
    ))
}

fn in_checkout(place: &Path, words: &[&str], keys: &[&Secret]) -> Option<(String, String, usize)> {
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).current_dir(place).stderr(Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let staged = git(&["diff", "--cached", "--unified=0", "--no-color", "--no-ext-diff"])?;
    if let Some(found) = added(&staged, keys) {
        return Some(found);
    }
    // everything: git add -A, -u, . ; git commit -a, -am, -qam
    let after = |verb: &str| words.iter().position(|w| *w == verb).map(|i| &words[i + 1..]).unwrap_or_default();
    let all = after("add").iter().any(|w| matches!(*w, "-A" | "--all" | "-u" | "--update" | "."))
        || after("commit").iter().any(|w| {
            // of joined short options, those before one that takes a value
            let short = w.strip_prefix('-').filter(|s| !s.starts_with('-')).unwrap_or("");
            *w == "--all" || short.split(['m', 'F', 'C', 'c', 't']).next().is_some_and(|s| s.contains('a'))
        });
    let top = git(&["rev-parse", "--show-prefix"])?;
    // else the files and folders the line names
    let named = |file: &str| {
        all || words.iter().any(|w| {
            let w = format!("{}{}", top.trim(), w.trim_start_matches("./").trim_end_matches('/'));
            !w.is_empty() && (file == w || file.starts_with(&format!("{w}/")))
        })
    };
    let changed = git(&["diff", "--unified=0", "--no-color", "--no-ext-diff"])?;
    for part in changed.split("\ndiff --git ") {
        if let Some(found) = added(part, keys).filter(|(_, file, _)| named(file)) {
            return Some(found);
        }
    }
    let new = git(&["ls-files", "--others", "--exclude-standard", "--full-name", "-z"])?;
    let root = git(&["rev-parse", "--show-toplevel"])?;
    new.split('\0').filter(|f| !f.is_empty() && named(f)).take(NEW_FILES).find_map(|file| {
        let path = Path::new(root.trim_end()).join(file);
        if std::fs::metadata(&path).ok()?.len() > NEW_BYTES {
            return None;
        }
        let text = String::from_utf8_lossy(&std::fs::read(&path).ok()?).into_owned();
        let (n, k) =
            text.lines().enumerate().find_map(|(n, l)| Some((n, keys.iter().find(|k| l.contains(k.value.trim()))?)))?;
        Some((k.name.clone(), file.to_string(), n + 1))
    })
}

/// The first added line of a diff that holds a key: its name, file, line.
fn added(diff: &str, keys: &[&Secret]) -> Option<(String, String, usize)> {
    let (mut file, mut line) = (String::new(), 0);
    for l in diff.lines() {
        if let Some(f) = l.strip_prefix("+++ ") {
            file = f.trim_start_matches("b/").to_string();
        } else if let Some(h) = l.strip_prefix("@@ ") {
            let start = h.split('+').nth(1).and_then(|p| p.split([',', ' ']).next()).and_then(|n| n.parse().ok());
            line = start.unwrap_or(0);
        } else if let Some(text) = l.strip_prefix('+') {
            if let Some(k) = keys.iter().find(|k| text.contains(k.value.trim())) {
                return Some((k.name.clone(), file, line));
            }
            line += 1;
        }
    }
    None
}

/// Where the code already holds a key: "$NAME in src/a.go:3" (pg doctor).
/// The values go to git on its input, not in its arguments, which other
/// programs could read.
pub fn in_code(keys: &[Secret], folder: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for k in worth_guarding(keys) {
        let child = Command::new("git")
            .args(["grep", "--untracked", "-I", "-n", "-F", "-f", "-"])
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(k.value.trim().as_bytes());
        }
        let Ok(found) = child.wait_with_output() else { continue };
        for l in String::from_utf8_lossy(&found.stdout).lines() {
            let mut parts = l.splitn(3, ':');
            if let (Some(file), Some(line)) = (parts.next(), parts.next())
                && !env_file(file)
            {
                out.push(format!("${} in {file}:{line}", k.name));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(name: &str, value: &str) -> Secret {
        Secret { title: name.into(), name: name.into(), value: value.into() }
    }

    #[test]
    fn a_value_on_its_way_into_code_is_stopped_and_not_repeated() {
        let keys = [key("SHOP_API", "shk_9f8e7d6c5b"), key("PORT", "8080"), key("BASE", "https://api.example.org")];
        let stop = |tool: &str, input: Value| stops(tool, &input, &keys, Path::new("."));
        let said = stop("Write", json!({"file_path": "a.go", "content": "k := \"shk_9f8e7d6c5b\""})).unwrap();
        assert!(said.contains("$SHOP_API into a.go") && !said.contains("shk_"), "{said}");
        let patch = "*** Begin Patch\n*** Update File: b.go\n-old\n+k = shk_9f8e7d6c5b\n*** End Patch";
        assert!(stop("apply_patch", json!({"command": patch})).unwrap().contains("b.go"));
        // taken out, in an env file, or no secret at all
        assert!(
            stop("Edit", json!({"file_path": "a.go", "old_string": "shk_9f8e7d6c5b", "new_string": "x"})).is_none()
        );
        assert!(stop("Write", json!({"file_path": "/w/.env", "content": "SHOP_API=shk_9f8e7d6c5b"})).is_none());
        assert!(stop("Write", json!({"file_path": ".env.example", "content": "SHOP_API=shk_9f8e7d6c5b"})).is_some());
        assert!(stop("Write", json!({"file_path": "a.go", "content": "8080 https://api.example.org"})).is_none());
    }

    #[test]
    fn commits_are_known_by_their_command_and_the_line_is_named() {
        assert!(commits("git commit -m x") && commits("cd a && git -c user.name=t commit -qm x"));
        assert!(!commits("git log --grep commits") && !commits("echo commit"));
        let diff = "+++ b/src/a.go\n@@ -1,0 +7,2 @@\n+fine\n+k = \"shk_9f8e7d6c5b\"\n";
        let k = key("SHOP_API", "shk_9f8e7d6c5b");
        assert_eq!(added(diff, &[&k]), Some(("SHOP_API".into(), "src/a.go".into(), 8)));
    }

    #[test]
    fn a_commit_is_looked_at_however_its_files_get_in() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        let git = |dir: &Path, args: &[&str]| {
            let id = ["-c", "user.name=t", "-c", "user.email=t@t"];
            assert!(Command::new("git").args(id).args(args).current_dir(dir).output().unwrap().status.success());
        };
        for dir in [&a, &b] {
            std::fs::create_dir_all(dir.join("src")).unwrap();
            git(dir, &["init", "-q"]);
            std::fs::write(dir.join("old.go"), "clean\n").unwrap();
            git(dir, &["add", "-A"]);
            git(dir, &["commit", "-qm", "init"]);
        }
        let keys = [key("SHOP_API", "shk_9f8e7d6c5b")];
        let stop = |command: &str| stops("Bash", &json!({"command": command}), &keys, &a);
        assert!(stop("git commit -qam wip").is_none());
        // a changed file
        std::fs::write(a.join("old.go"), "k := \"shk_9f8e7d6c5b\"\n").unwrap();
        for c in [
            "git commit -am x",
            "git commit -qam x",
            "git commit -m x old.go",
            "git -c a.b=c add -u && git commit -m x",
        ] {
            assert!(stop(c).is_some_and(|s| s.contains("$SHOP_API (old.go:1)")), "{c}");
        }
        assert!(stop("git commit -m 'about old things'").is_none(), "not in this commit");
        std::fs::write(a.join("old.go"), "clean\n").unwrap();
        // a new one, here and in a checkout the line goes to
        std::fs::write(a.join("src/new.go"), "\nk := \"shk_9f8e7d6c5b\"\n").unwrap();
        std::fs::write(b.join("new.go"), "shk_9f8e7d6c5b").unwrap();
        for c in
            ["git add -A && git commit -m x", "git add src && git commit -m x", "git add ./src/new.go; git commit -m x"]
        {
            assert!(stop(c).is_some_and(|s| s.contains("(src/new.go:2)")), "{c}");
        }
        assert!(stop("git add old.go && git commit -m x").is_none());
        for c in ["cd ../b && git add . && git commit -m x", "git -C ../b add new.go && git -C ../b commit -m x"] {
            assert!(stop(c).is_some_and(|s| s.contains("(new.go:1)")), "{c}");
        }
        git(&a, &["add", "-A"]);
        assert!(stop("git commit -m x").is_some());
    }
}
