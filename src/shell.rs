//! What a command line runs, read by a shell's grammar and not by its words:
//! each command as its words without their quotes, those inside others too
//! (`$(...)`, `bash -c "..."`, `sudo ...`, a here-document given to a shell).
//! What a script does when it runs is not seen.

use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Parser};

/// Command lines inside command lines that are looked into.
const DEEP: usize = 6;

/// Shells: `-c` gives them a command line, else they read one.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "fish", "ash", "pwsh", "powershell"];
/// These run the command that follows their own options.
const RUN_THE_REST: &[&str] = &[
    "sudo", "doas", "env", "nohup", "time", "command", "builtin", "exec", "nice", "ionice", "timeout", "setsid",
    "stdbuf", "xargs", "watch", "ssh", "eval",
];
/// What comes first for these is a text, a file or a folder, never the name
/// of something they do.
const TAKE_TEXT: &[&str] = &[
    "echo", "printf", "grep", "egrep", "fgrep", "rg", "ag", "ack", "sed", "awk", "find", "fd", "cat", "bat", "less",
    "head", "tail", "ls", "which", "type", "whereis", "man", "touch", "mkdir", "rmdir", "rm", "cp", "mv", "ln", "cd",
    "pushd", "test", "[", "wc", "sort", "diff", "stat", "file", "open", "xdg-open", "export", "read",
];
/// Options of git itself that take the next word.
const GIT_TAKES: &[&str] = &["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--config-env", "--attr-source"];

/// The commands of a line in their order, each as its words.
pub fn commands(line: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    read(line, &mut HashMap::new(), DEEP, &mut out);
    out
}

fn read(line: &str, vars: &mut HashMap<String, String>, deep: usize, out: &mut Vec<Vec<String>>) {
    let mut parser = Parser::new();
    if deep == 0 || parser.set_language(&tree_sitter_bash::LANGUAGE.into()).is_err() {
        return;
    }
    if let Some(tree) = parser.parse(line, None) {
        visit(tree.root_node(), line, vars, deep, out);
    }
}

fn visit(node: Node, line: &str, vars: &mut HashMap<String, String>, deep: usize, out: &mut Vec<Vec<String>>) {
    match node.kind() {
        "comment" | "heredoc_body" => return,
        "variable_assignment" => {
            if let (Some(name), Some(value)) = (node.child_by_field_name("name"), node.child_by_field_name("value")) {
                let value = text(value, line, vars);
                vars.insert(line[name.byte_range()].to_string(), value);
            }
        }
        "command" => {
            let words = words(node, line, vars);
            let shell = words.first().is_some_and(|w| SHELLS.contains(&program(w).as_str()));
            given(words, vars, deep, out);
            // a here-document or a string is what a shell reads
            let around = node.parent().filter(|p| p.kind() == "redirected_statement");
            for from in [Some(node), around].into_iter().flatten().filter(|_| shell) {
                let mut c = from.walk();
                for part in from.children(&mut c) {
                    let mut c = part.walk();
                    for body in part.children(&mut c) {
                        if body.kind() == "heredoc_body" {
                            read(&line[body.byte_range()], vars, deep - 1, out);
                        } else if part.kind() == "herestring_redirect" && body.is_named() {
                            read(&text(body, line, vars), vars, deep - 1, out);
                        }
                    }
                }
            }
        }
        _ => {}
    }
    let mut c = node.walk();
    for child in node.children(&mut c) {
        visit(child, line, vars, deep, out);
    }
}

/// A command, and the ones it is given to run.
fn given(words: Vec<String>, vars: &mut HashMap<String, String>, deep: usize, out: &mut Vec<Vec<String>>) {
    let Some(first) = words.first().map(|w| program(w)) else { return };
    let mut inner: Vec<String> = Vec::new();
    // `sh -c "..."`, `su -c "..."`: joined short options too (-lc)
    let script = |w: &String| {
        w.eq_ignore_ascii_case("-command")
            || w.strip_prefix('-').is_some_and(|o| o.ends_with('c') && o.chars().all(|c| c.is_ascii_lowercase()))
    };
    if SHELLS.contains(&first.as_str()) || first == "su" {
        inner.extend(words.iter().position(script).and_then(|i| words.get(i + 1)).cloned());
    }
    if RUN_THE_REST.contains(&first.as_str()) {
        // where its own options end cannot be told for each: every place the
        // command may begin at is read. A word right after an option may be
        // its value (`nice -n 5`); a time or a host comes before the command
        let rest = &words[1..];
        let mut left = if matches!(first.as_str(), "timeout" | "ssh") { 2 } else { 1 };
        for (i, w) in rest.iter().enumerate() {
            if left == 0 {
                break;
            }
            if w.starts_with('-') || is_assignment(w) {
                continue;
            }
            inner.push(match first.as_str() {
                // these give what follows to a shell as one text
                "eval" | "ssh" | "watch" => rest[i..].join(" "),
                _ => rest[i..].iter().map(|w| quoted(w)).collect::<Vec<_>>().join(" "),
            });
            if i == 0 || !rest[i - 1].starts_with('-') {
                left -= 1;
            }
        }
    }
    out.push(words);
    for line in inner {
        read(&line, vars, deep - 1, out);
    }
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=')
        .is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

fn words(command: Node, line: &str, vars: &HashMap<String, String>) -> Vec<String> {
    let mut c = command.walk();
    let mut out: Vec<String> = Vec::new();
    for part in command.children(&mut c) {
        match part.kind() {
            "variable_assignment" | "file_redirect" | "heredoc_redirect" | "herestring_redirect" => {}
            // `$CMD x`: what a variable of the line holds is several words
            "command_name" | "simple_expansion" if line[part.byte_range()].starts_with('$') => {
                out.extend(text(part, line, vars).split_whitespace().map(str::to_string));
            }
            _ => out.push(text(part, line, vars)),
        }
    }
    out
}

/// A word as the shell hands it on.
fn text(node: Node, line: &str, vars: &HashMap<String, String>) -> String {
    let raw = &line[node.byte_range()];
    match node.kind() {
        "raw_string" => raw.trim_matches('\'').to_string(),
        "ansi_c_string" => raw.trim_start_matches('$').trim_matches('\'').to_string(),
        "word" => unescaped(raw),
        "string_content" => unescaped(raw),
        "simple_expansion" | "expansion" => {
            let name = raw.trim_start_matches(['$', '{']).trim_end_matches('}');
            vars.get(name).cloned().unwrap_or_else(|| raw.to_string())
        }
        "string" => {
            // (spaces around an expansion are between its parts)
            let (mut out, mut at) = (String::new(), node.start_byte() + 1);
            let mut c = node.walk();
            for part in node.named_children(&mut c) {
                out.push_str(&line[at.min(part.start_byte())..part.start_byte()]);
                out.push_str(&text(part, line, vars));
                at = part.end_byte();
            }
            out.push_str(line[at..node.end_byte()].trim_end_matches('"'));
            out
        }
        "concatenation" | "command_name" | "translated_string" => {
            let mut c = node.walk();
            node.children(&mut c).map(|part| text(part, line, vars)).collect()
        }
        _ => raw.to_string(),
    }
}

fn unescaped(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next().filter(|c| *c != '\n')),
            c => out.push(c),
        }
    }
    out
}

/// "/usr/bin/git" and "git.exe" are git.
fn program(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word).to_lowercase();
    name.strip_suffix(".exe").map(str::to_string).unwrap_or(name)
}

/// Whether a command is what `rule` names: "git push" is a git whose command
/// is push, whatever options stand between; "push" alone is any program told
/// to push, or one of that name. `here`: where it runs, for git's aliases.
pub fn is(words: &[String], rule: &str, here: &Path) -> bool {
    let rule: Vec<String> = rule.split_whitespace().map(str::to_lowercase).collect();
    let (Some(first), Some(wanted)) = (words.first().map(|w| program(w)), rule.first()) else { return false };
    if rule.len() == 1 {
        return first == *wanted || !TAKE_TEXT.contains(&first.as_str()) && told(&first, &words[1..], &rule, here);
    }
    first == *wanted && told(&first, &words[1..], &rule[1..], here)
}

/// Whether the words after a program begin with these, options and their
/// values passed over.
fn told(program: &str, words: &[String], wanted: &[String], here: &Path) -> bool {
    let git = program == "git";
    let mut wanted = wanted.iter().peekable();
    let (mut value, mut maybe) = (false, false);
    for (i, w) in words.iter().enumerate() {
        let Some(next) = wanted.peek() else { return true };
        if std::mem::take(&mut value) {
            continue;
        }
        if w.starts_with('-') && w.len() > 1 {
            // an option asked for by name counts as a word
            if w.eq_ignore_ascii_case(next) {
                wanted.next();
            }
            value = git && GIT_TAKES.contains(&w.as_str());
            maybe = !git && !w.contains('=');
            continue;
        }
        if w.eq_ignore_ascii_case(next) {
            wanted.next();
            maybe = false;
            continue;
        }
        if git && let Some(line) = alias(w, words, here) {
            let more = words[i + 1..].iter().map(|w| quoted(w)).collect::<Vec<_>>().join(" ");
            let rest: Vec<&str> = wanted.map(String::as_str).collect();
            return match line.strip_prefix('!') {
                Some(shell) => commands(shell).iter().any(|c| is(c, &format!("git {}", rest.join(" ")), Path::new(""))),
                None => commands(&format!("git {line} {more}"))
                    .iter()
                    .any(|c| is(c, &format!("git {}", rest.join(" ")), Path::new(""))),
            };
        }
        // a value of the option before it, perhaps
        if !std::mem::take(&mut maybe) {
            return false;
        }
    }
    wanted.peek().is_none()
}

/// What a git alias stands for: of the line itself (-c alias.p=push), or of
/// the settings. An empty `here` asks no settings (an alias of an alias).
fn alias(name: &str, words: &[String], here: &Path) -> Option<String> {
    let key = format!("alias.{name}=");
    if let Some(said) = words.iter().find_map(|w| w.strip_prefix(&key)) {
        return Some(said.to_string());
    }
    if here.as_os_str().is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let out = std::process::Command::new("git")
        .args(["config", "--get", &format!("alias.{name}")])
        .current_dir(here)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !line.is_empty()).then_some(line)
}

/// The folder each command of a line runs in, as `cd` moves it.
pub fn placed(line: &str, here: &Path) -> Vec<(std::path::PathBuf, Vec<String>)> {
    let mut at = here.to_path_buf();
    commands(line)
        .into_iter()
        .map(|c| {
            if matches!(c.first().map(String::as_str), Some("cd" | "pushd"))
                && let Some(to) = c.iter().skip(1).find(|w| !w.starts_with('-'))
            {
                at = at.join(to);
            }
            (at.clone(), c)
        })
        .collect()
}

/// The folder a git command works in: `-C`, one after the other.
pub fn git_folder(words: &[String], here: &Path) -> std::path::PathBuf {
    words.windows(2).filter(|p| p[0] == "-C").fold(here.to_path_buf(), |at, p| at.join(&p[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(line: &str, rule: &str) -> bool {
        commands(line).iter().any(|c| is(c, rule, Path::new("")))
    }

    #[test]
    fn a_command_is_known_however_it_is_written() {
        for line in [
            "git push",
            "git push origin main --force",
            "git 'push'",
            "g\\it \"push\"",
            "/usr/bin/git push",
            "git.exe push",
            "git -C ../shop push",
            "git -c user.name=x --no-pager push",
            "git --git-dir /a/.git --work-tree /a push",
            "git -c alias.p=push p origin",
            "echo $(git push)",
            "echo \"done: $(git push)\"",
            "x=`git push`",
            "(cd a && git push)",
            "make && git push || true",
            "if true; then git push; fi",
            "for r in a b; do git -C $r push; done",
            "f() { git push; }; f",
            "bash -c 'git push'",
            "bash -lc \"cd a && git push\"",
            "sh -c \"bash -c 'git push'\"",
            "eval git push",
            "eval \"git push\"",
            "sudo -u me git push",
            "env A=1 git push",
            "A=1 git push",
            "GIT_SSH=x timeout 30 git push",
            "nohup nice -n 5 git push &",
            "ssh host 'cd a; git push'",
            "ssh -p 22 host git push",
            "echo a | xargs -n1 git push",
            "bash <<'E'\ngit push\nE",
            "bash <<< 'git push'",
            "P=push; git $P",
            "G='git push'; $G",
            "git \\\n  push",
        ] {
            assert!(runs(line, "git push"), "{line}\n{:?}", commands(line));
            assert!(runs(line, "push"), "{line}");
        }
    }

    #[test]
    fn what_only_mentions_a_command_is_not_it() {
        for line in [
            "grep -rn push src/",
            "grep -rn 'git push' .",
            "rg \"git push\"",
            "echo git push",
            "echo 'git push'",
            "printf 'git push\\n' > notes.md",
            "git stash push",
            "git log --grep push",
            "git commit -m 'git push later'",
            "git commit -m \"then push\"",
            "git config alias.p push",
            "git branch push",
            "git checkout push",
            "cat push.md",
            "ls push",
            "# git push",
            "ls # git push",
            "cat <<'E' > a.md\ngit push\nE",
            "pg find \"git push\"",
            "sed -i 's/push/pull/' a",
            "git pull && ls push",
            "npm run test",
            "awk '/push/' log",
            "cd push && ls",
            "git diff push..main",
        ] {
            assert!(!runs(line, "git push"), "{line}\n{:?}", commands(line));
            assert!(!runs(line, "push"), "{line}\n{:?}", commands(line));
        }
        assert!(runs("npm publish --access public", "publish") && runs("cargo publish", "cargo publish"));
        assert!(runs("terraform -chdir=a apply", "terraform apply") && runs("rm -rf /a", "rm -rf"));
        assert!(!runs("rm a", "rm -rf") && !runs("", "git push") && !runs("git", "git push"));
    }

    #[test]
    fn a_folder_follows_cd_and_dash_c() {
        let all = placed("cd a && git -C b -C c commit; cd /x; git commit", Path::new("/w"));
        let git: Vec<_> = all.iter().filter(|(_, c)| c[0] == "git").map(|(at, c)| git_folder(c, at)).collect();
        assert_eq!(git, [Path::new("/w/a/b/c"), Path::new("/x")]);
    }

    #[test]
    fn a_broken_line_is_no_trouble() {
        for line in ["git push '", "$(", "\"", "((", "a | | b", "ş'ı\"ğ", "<<E", "git $", "${", &"(".repeat(5000)] {
            commands(line);
        }
    }
}
