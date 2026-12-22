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

/// A key in what the commit would take in.
fn in_commit(command: &str, keys: &[&Secret], cwd: &Path) -> Option<String> {
    let staged = &["diff", "--cached", "--unified=0", "--no-color", "--no-ext-diff"][..];
    // commit -a, or files added in the same line: what is not staged yet too
    let all = &["diff", "HEAD", "--unified=0", "--no-color", "--no-ext-diff"][..];
    let wide = command.contains(" -a") || command.contains("--all") || command.contains("git add");
    let out = Command::new("git").args(if wide { all } else { staged }).current_dir(cwd).output().ok()?;
    let (key, file, line) = added(&String::from_utf8_lossy(&out.stdout), keys)?;
    Some(format!(
        "Paragma: this commit would hold the value of ${key} ({file}:{line}). Take it out and read it from the \
         environment, then commit."
    ))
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
}
