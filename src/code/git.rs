//! What git knows about a code folder: what changed since the last commit
//! (by line), and which files usually change together.

use crate::project::personal::ProjectBoundary;
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let o = Command::new("git").args(["-c", "core.quotepath=off"]).args(args).current_dir(dir).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Logs asked for in this run of pg, by folder and arguments: started early
/// (`log_ahead`) they run beside other work, and a second ask waits for the
/// first instead of starting git again.
type Log = std::sync::Arc<std::sync::OnceLock<Option<String>>>;
/// A folder and the arguments of a log.
type LogKey = (std::path::PathBuf, Vec<String>);
static LOGS: std::sync::Mutex<Vec<(LogKey, Log)>> = std::sync::Mutex::new(Vec::new());

fn log_cell(dir: &Path, args: &[String]) -> Log {
    let mut all = LOGS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, l)) = all.iter().find(|((d, a), _)| d == dir && a == args) {
        return l.clone();
    }
    let l = Log::default();
    all.push(((dir.to_path_buf(), args.to_vec()), l.clone()));
    l
}

/// `git log` with these arguments, once a run of pg.
fn log_once(dir: &Path, args: Vec<String>) -> Option<String> {
    let cell = log_cell(dir, &args);
    cell.get_or_init(|| git(dir, &args.iter().map(String::as_str).collect::<Vec<_>>())).clone()
}

fn log_ahead(dir: &Path, args: Vec<String>) {
    if !is_repo(dir) {
        return;
    }
    let cell = log_cell(dir, &args);
    if cell.get().is_none() {
        let dir = dir.to_path_buf();
        std::thread::spawn(move || {
            cell.get_or_init(|| git(&dir, &args.iter().map(String::as_str).collect::<Vec<_>>()));
        });
    }
}

fn since_args(time: i64) -> Vec<String> {
    ["log", &format!("--since=@{time}"), "--name-only", "-z", "--no-renames", "--format=%x00%H%x1f%ct"]
        .map(str::to_string)
        .to_vec()
}

fn together_args(commits: usize) -> Vec<String> {
    ["log", "--name-only", "--format=%x00", "-n", &commits.to_string()].map(str::to_string).to_vec()
}

/// Starts `since` in the background, for a call later in this run.
pub fn since_ahead(dir: &Path, time: i64) {
    log_ahead(dir, since_args(time));
}

/// Starts `changed_together` in the background, for a call later in this run.
pub fn together_ahead(dir: &Path, commits: usize) {
    log_ahead(dir, together_args(commits));
}

/// The ignore list of a working tree that git shares with nobody.
pub fn exclude_file(dir: &Path) -> Option<std::path::PathBuf> {
    let path = git(dir, &["rev-parse", "--git-path", "info/exclude"])?;
    let path = dir.join(path.trim_end_matches(['\n', '\r']));
    std::fs::create_dir_all(path.parent()?).ok()?;
    Some(path)
}

/// Whether git tracks a file, or would with `git add`.
pub fn would_take(file: &Path) -> bool {
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else { return false };
    let name = name.to_string_lossy();
    git(dir, &["ls-files", "--cached", "--others", "--exclude-standard", "--", &name])
        .is_some_and(|t| !t.trim().is_empty())
}

/// The commits made in a span of time, oldest first: "1a2b3c4 subject".
pub fn commits_between(dir: &Path, from: i64, to: i64) -> Vec<String> {
    let (from, to) = (format!("--since=@{}", from - 1), format!("--until=@{to}"));
    git(dir, &["log", "--reverse", "--no-merges", "--format=%h %s", &from, &to])
        .map(|t| t.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// A file as it was in the last commit; None when it was not there.
pub fn at_head(dir: &Path, path: &str) -> Option<String> {
    git(dir, &["show", &format!("HEAD:./{path}")])
}

/// A file as it was at a commit; None when it was not there or git does
/// not know the commit.
pub fn at_commit(dir: &Path, commit: &str, path: &str) -> Option<String> {
    git(dir, &["show", &format!("{commit}:./{path}")])
}

pub fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists()
}

/// The changed line ranges of a file; None for a new file (all of it).
pub type Lines = Option<Vec<(usize, usize)>>;

/// What changed in a folder: files with their changed lines.
pub type Changed = Vec<(String, Lines)>;

/// Finding what changed, started early for a Changed result later in this
/// run: git runs while the code index is brought up to date.
static AHEAD: std::sync::Mutex<Vec<(std::path::PathBuf, std::thread::JoinHandle<Changed>)>> =
    std::sync::Mutex::new(Vec::new());

/// Starts finding what changed in these folders. Only where `changed` is
/// sure to follow, and after anything that could change the files.
pub fn changed_ahead<P: AsRef<Path>>(dirs: impl IntoIterator<Item = P>, home: &crate::project::Home) {
    let scope = ProjectBoundary::new(&home.root);
    let Ok(mut ahead) = AHEAD.lock() else { return };
    for d in dirs {
        let d = d.as_ref().to_path_buf();
        if !is_repo(&d) || ahead.iter().any(|(x, _)| *x == d) {
            continue;
        }
        let dir = d.clone();
        let scope = scope.clone();
        ahead.push((d, std::thread::spawn(move || find_changed(&dir, &scope))));
    }
}

/// What `changed` found in this run of pg: asked again (the brief, then
/// the code expert's warnings), git is not run again.
static FOUND: std::sync::Mutex<Vec<(std::path::PathBuf, Changed)>> = std::sync::Mutex::new(Vec::new());

/// Files changed since the last commit, with their changed lines.
pub fn changed(dir: &Path, scope: &ProjectBoundary) -> Changed {
    if let Some(known) = FOUND.lock().ok().and_then(|f| f.iter().find(|(d, _)| d == dir).map(|(_, c)| c.clone())) {
        return known;
    }
    let started = AHEAD.lock().ok().and_then(|mut a| a.iter().position(|(x, _)| x == dir).map(|i| a.swap_remove(i).1));
    let found = match started.map(|h| h.join()) {
        Some(Ok(found)) => found,
        _ => find_changed(dir, scope),
    };
    if let Ok(mut f) = FOUND.lock() {
        f.push((dir.to_path_buf(), found.clone()));
    }
    found
}

/// Enumerate names before asking Git for text. No excluded path is passed
/// to a patch-producing command, including the optional provider context.
fn allowed_diff_paths(dir: &Path, scope: &ProjectBoundary) -> Vec<String> {
    let names =
        git(dir, &["diff", "HEAD", "--relative", "--name-only", "-z", "--no-renames", "--no-ext-diff", "--", "."])
            .unwrap_or_default();
    names
        .split('\0')
        .filter(|path| !path.is_empty() && !scope.excludes_checkout(&dir.join(path)))
        .map(str::to_owned)
        .collect()
}

fn checkout_patches(dir: &Path, scope: &ProjectBoundary, args: &[&str], most: usize) -> Vec<String> {
    let paths = allowed_diff_paths(dir, scope);
    let mut out = Vec::new();
    // Bound argument length conservatively for Windows and Unix shells.
    // Each literal batch is a separate diff, never a wildcard or a root.
    let mut batch = Vec::new();
    let mut units = 0;
    let mut add = |batch: &mut Vec<&str>| {
        if !batch.is_empty() {
            let argv =
                [["--literal-pathspecs", "diff", "HEAD", "--relative"].as_slice(), args, &["--"], batch.as_slice()]
                    .concat();
            if let Some(diff) = git(dir, &argv) {
                out.push(diff);
            }
            batch.clear();
        }
    };
    for path in paths.iter().take(most) {
        let len = path.encode_utf16().count().saturating_mul(2) + 3;
        if units + len > 12_000 {
            add(&mut batch);
            units = 0;
        }
        batch.push(path.as_str());
        units += len;
    }
    add(&mut batch);
    out
}

fn find_changed(dir: &Path, scope: &ProjectBoundary) -> Changed {
    if !is_repo(dir) {
        return Vec::new();
    }
    // the two run side by side
    let (diff, untracked) = std::thread::scope(|s| {
        let untracked = s.spawn(|| git(dir, &["ls-files", "-z", "--others", "--exclude-standard"]));
        // Request both sides even for a staged rename with no line edits.
        // Raw paths also cover binary/empty files without patch headers.
        let diff = checkout_patches(
            dir,
            scope,
            &[
                "-U0",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--no-renames",
                "--raw",
                "-z",
                "--patch",
            ],
            usize::MAX,
        );
        (diff, untracked.join().ok().flatten())
    });
    let mut out: Vec<(String, Lines)> = Vec::new();
    for diff in diff {
        let (raw, diff) = diff.split_once("\0\0").unwrap_or(("", &diff));
        let mut file: Option<String> = None;
        let mut was: Option<String> = None;
        let mut header = false;
        for line in diff.lines() {
            if line.starts_with("diff --git ") {
                header = true;
                file = None;
                was = None;
            } else if header && let Some(f) = line.strip_prefix("--- ").and_then(|f| diff_path(f, "a/")) {
                was = Some(f);
            } else if header && let Some(f) = line.strip_prefix("+++ ").and_then(|f| diff_path(f, "b/")) {
                header = false;
                file = Some(f.clone());
                out.push((f, Some(Vec::new())));
            } else if header && line.starts_with("+++ /dev/null") {
                header = false;
                // deleted: all of it is a change
                file = None;
                if let Some(f) = was.take() {
                    out.push((f, None));
                }
            } else if let Some(h) = line.strip_prefix("@@ ")
                && file.is_some()
                && let Some(range) = hunk(h)
                && let Some((_, Some(ranges))) = out.last_mut()
            {
                ranges.push(range);
            }
        }
        let mut paths = raw.split('\0');
        let mut seen: std::collections::HashSet<String> = out.iter().map(|(p, _)| p.clone()).collect();
        while let (Some(meta), Some(path)) = (paths.next(), paths.next()) {
            if seen.insert(path.to_string()) {
                let ranges = (!meta.ends_with(['A', 'D'])).then(Vec::new);
                out.push((path.to_string(), ranges));
            }
        }
    }
    if let Some(untracked) = untracked {
        out.extend(
            untracked
                .split_terminator('\0')
                .filter(|file| !scope.excludes_checkout(&dir.join(file)))
                .map(|l| (l.to_string(), None)),
        );
    }
    out
}

/// A canonical worktree root, including when the command runs in a
/// subdirectory. A nested repository has its own root.
pub fn worktree_root(dir: &Path) -> Option<std::path::PathBuf> {
    let root = git(dir, &["rev-parse", "--show-toplevel"])?;
    let root = root.strip_suffix('\n')?;
    if root.contains(char::REPLACEMENT_CHARACTER) || !Path::new(root).is_absolute() {
        return None;
    }
    Path::new(root).canonicalize().ok()
}

pub struct CheckoutStatus {
    pub identity: Vec<String>,
    pub paths: Vec<String>,
    pub branch: Option<String>,
}

/// A fresh, fail-closed sample for test evidence, not the cached line diff.
/// Status v2 gives us the full commit, branch, index state and every changed
/// path in one call. Ignored build artifacts are outside this sample.
pub fn checkout_status(dir: &Path) -> Option<CheckoutStatus> {
    if !is_repo(dir) {
        return None;
    }
    let status = git(
        dir,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "--no-ahead-behind",
            "--no-renames",
            "--ignore-submodules=none",
            "--untracked-files=all",
            "-z",
        ],
    )?;
    let mut identity = Vec::new();
    let mut paths = Vec::new();
    let (mut head, mut branch) = (false, None);
    for entry in status.split_terminator('\0') {
        if let Some(oid) = entry.strip_prefix("# branch.oid ") {
            if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            head = true;
        } else if let Some(name) = entry.strip_prefix("# branch.head ") {
            if name.is_empty() || name.contains(char::REPLACEMENT_CHARACTER) {
                return None;
            }
            branch = Some((name != "(detached)").then(|| name.to_owned()));
        } else if entry.starts_with("# ") {
            continue; // upstream counters do not describe the checkout
        } else {
            let path = if entry.starts_with("1 ") {
                entry.splitn(9, ' ').nth(8)?
            } else {
                entry.strip_prefix("? ")? // unmerged/unrecognised status: not evidence
            };
            if path.is_empty() || path.contains(char::REPLACEMENT_CHARACTER) {
                return None;
            }
            paths.push(path.to_owned());
        }
        identity.push(entry.to_owned());
    }
    identity.sort_unstable();
    paths.sort_unstable();
    head.then_some(CheckoutStatus { identity, paths, branch: branch? })
}

/// A path in a diff's ---/+++ line: after its "a/" or "b/", without the
/// tab git adds when it has a space, and unquoted when git quoted it (a
/// quote, a backslash or a control character in it).
fn diff_path(f: &str, side: &str) -> Option<String> {
    let f = f.trim_end_matches(['\t', '\r']);
    if let Some(q) = f.strip_prefix('"').and_then(|q| q.strip_suffix('"')) {
        return unquote(q).strip_prefix(side).map(str::to_string);
    }
    f.strip_prefix(side).map(str::to_string)
}

/// Git's C-style quoting taken off: \" \\ \t \n and octal bytes (UTF-8).
fn unquote(q: &str) -> String {
    let b = q.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            let c = b[i + 1];
            if (b'0'..=b'7').contains(&c)
                && i + 4 <= b.len()
                && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 4]).unwrap_or(""), 8)
            {
                out.push(v);
                i += 4;
                continue;
            }
            out.push(match c {
                b't' => b'\t',
                b'n' => b'\n',
                other => other,
            });
            i += 2;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// "@@ -10,2 +12,3 @@" -> lines 12 to 14 of the new file.
fn hunk(h: &str) -> Option<(usize, usize)> {
    let new = h.split_whitespace().find(|p| p.starts_with('+'))?.trim_start_matches('+');
    let (start, len): (usize, usize) = match new.split_once(',') {
        Some((s, l)) => (s.parse().ok()?, l.parse().ok()?),
        None => (new.parse().ok()?, 1),
    };
    // a pure deletion still touches the line it happened at
    Some((start.max(1), (start + len.max(1) - 1).max(1)))
}

/// None for a detached HEAD or a folder outside a repository.
pub fn branch(dir: &Path) -> Option<String> {
    let name = git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    Some(name.trim().to_string()).filter(|name| !name.is_empty())
}

/// A release: a tag that is a version ("v1.2.0", "1.2").
pub struct Release {
    pub name: String,
    pub version: Vec<u32>,
    pub at: i64,
}

/// Tags looked at, the highest versions first.
const RELEASES: usize = 200;

fn releases_args() -> Vec<String> {
    let args =
        ["for-each-ref", "--merged=HEAD", "--sort=-v:refname", "--format=%(refname:strip=2)%09%(creatordate:unix)"];
    args.map(str::to_string).into_iter().chain([format!("--count={RELEASES}"), "refs/tags".into()]).collect()
}

/// Starts `releases` in the background, for a call later in this run.
pub fn releases_ahead(dir: &Path) {
    log_ahead(dir, releases_args());
}

/// The versions released up to the commit checked out. Previews
/// ("v2.0.0-rc.1") and tags of one package among several are not counted.
pub fn releases(dir: &Path) -> Vec<Release> {
    if !is_repo(dir) {
        return Vec::new();
    }
    let read = |line: &str| {
        let (name, at) = line.split_once('\t')?;
        let numbers = name.strip_prefix(['v', 'V']).unwrap_or(name);
        let version = numbers.split('.').map(|n| n.parse().ok()).collect::<Option<Vec<u32>>>()?;
        (version.len() > 1).then_some(Release { name: name.to_string(), version, at: at.trim().parse().ok()? })
    };
    log_once(dir, releases_args()).unwrap_or_default().lines().filter_map(read).collect()
}

/// The commit checked out (its first 12 characters).
pub fn head(dir: &Path) -> Option<String> {
    let h = git(dir, &["rev-parse", "HEAD"])?;
    Some(h.trim().chars().take(12).collect())
}

/// Checkout history visible to this project. Inspect changed names before
/// requesting any subjects. Mixed commits are rendered with an ordinary
/// source count, never the original message; private-only commits are omitted.
pub fn since(dir: &Path, time: i64, scope: &ProjectBoundary) -> (Vec<String>, Vec<String>) {
    let mut files = Vec::new();
    let subjects = scoped_history(dir, time, scope, None)
        .into_iter()
        .map(|c| {
            for file in c.files {
                if !files.contains(&file) {
                    files.push(file);
                }
            }
            c.subject
        })
        .collect();
    (subjects, files)
}

pub(crate) struct ScopedCommit {
    pub subject: String,
    pub files: Vec<String>,
}

pub(crate) fn scoped_history(
    dir: &Path,
    time: i64,
    scope: &ProjectBoundary,
    limit: Option<usize>,
) -> Vec<ScopedCommit> {
    if scope.data_path(dir) {
        return Vec::new();
    }
    let Some(repository) = worktree_root(dir) else { return Vec::new() };
    let Ok(linked) = dir.canonicalize() else { return Vec::new() };
    let mut args = since_args(time);
    if let Some(limit) = limit {
        args.extend(["-n".into(), limit.to_string()]);
    }
    let Some(log) = log_once(dir, args) else { return Vec::new() };
    let mut commits = Vec::new();
    // `git log -z` terminates names with NUL. The format marks each hash
    // with one extra NUL; Git separates its first name with one newline.
    for commit in log.trim_start_matches('\0').split("\0\0") {
        let (header, names) = commit.split_once('\0').unwrap_or((commit, ""));
        let Some((hash, at)) = header.split_once('\x1f') else { continue };
        if at.parse::<i64>().is_err() {
            continue;
        }
        if !matches!(hash.len(), 40 | 64) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let mut mixed = false;
        let mut files = Vec::new();
        for name in names.strip_prefix('\n').unwrap_or(names).split_terminator('\0') {
            if name.is_empty() {
                continue;
            }
            let path = Path::new(name);
            if name.contains(char::REPLACEMENT_CHARACTER)
                || !path.components().all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                mixed = true;
                continue;
            }
            let full = repository.join(path);
            let Ok(rel) = full.strip_prefix(&linked) else {
                mixed = true;
                continue;
            };
            if scope.excludes_checkout(&full) {
                mixed = true;
                continue;
            }
            let rel = rel.to_string_lossy().replace('\\', "/");
            if !files.contains(&rel) {
                files.push(rel);
            }
        }
        if !files.is_empty() {
            commits.push((hash, files, mixed));
        }
    }
    let mut labels = HashMap::new();
    let safe: Vec<_> = commits.iter().filter_map(|(hash, _, mixed)| (!mixed).then_some(*hash)).collect();
    for batch in safe.chunks(96) {
        let argv = [["show", "--no-patch", "--no-notes", "--format=%H%x00%s%x00"].as_slice(), batch].concat();
        let Some(shown) = git(dir, &argv) else { continue };
        let mut parts = shown.split_terminator('\0');
        while let (Some(hash), Some(subject)) = (parts.next(), parts.next()) {
            if batch.contains(&hash.trim()) {
                labels.insert(hash.trim().to_string(), subject.to_string());
            }
        }
    }
    commits
        .into_iter()
        .map(|(hash, files, _)| {
            let n = files.len();
            let subject = labels
                .remove(hash)
                .unwrap_or_else(|| format!("Updated {n} checkout {}", if n == 1 { "source" } else { "sources" }));
            ScopedCommit { subject, files }
        })
        .collect()
}

/// How often each other file changed in the same commit as each file, over
/// the last commits.
pub fn changed_together(dir: &Path, commits: usize) -> HashMap<String, Vec<(String, usize)>> {
    let mut pairs: HashMap<String, HashMap<String, usize>> = HashMap::new();
    let Some(log) = log_once(dir, together_args(commits)) else {
        return HashMap::new();
    };
    for commit in log.split('\0') {
        let files: Vec<&str> = commit.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if files.len() < 2 || files.len() > 30 {
            continue; // one file says nothing; a huge commit is a refactor or an import
        }
        for a in &files {
            for b in &files {
                if a != b {
                    *pairs.entry(a.to_string()).or_default().entry(b.to_string()).or_default() += 1;
                }
            }
        }
    }
    pairs
        .into_iter()
        .map(|(f, others)| {
            let mut v: Vec<(String, usize)> = others.into_iter().filter(|(_, n)| *n >= 2).collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            v.truncate(5);
            (f, v)
        })
        .filter(|(_, v)| !v.is_empty())
        .collect()
}

#[cfg(test)]
mod source_scope_tests {
    use super::*;

    #[test]
    fn linked_subdirectory_uses_one_relative_base_for_git_context_and_history() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let checkout = temp.path().join("checkout");
        let team = checkout.join("interface");
        let home = team.join("data-home");
        std::fs::create_dir_all(&home)?;
        let normal = team.join("guide.md");
        let unrelated = checkout.join("README.md");
        let memory = home.join("overview.md");
        let ok = |args: &[&str]| assert!(git(&checkout, args).is_some(), "git {args:?}");
        let commit = |message: &str| {
            ok(&[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.org",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                message,
            ])
        };
        ok(&["init", "-q"]);
        std::fs::write(&normal, "Checkout guide.\n")?;
        ok(&["add", "interface/guide.md"]);
        commit("Add interface guide");
        std::fs::write(&unrelated, "Root documentation.\n")?;
        std::fs::write(&memory, "Memory fixture.\n")?;
        ok(&["add", "."]);
        commit("Local housekeeping");
        std::fs::write(&normal, "Update guide.\n")?;
        std::fs::write(&memory, "Updated memory fixture.\n")?;
        ok(&["add", "."]);
        commit("Coordinate the documentation update");
        let scope = ProjectBoundary::new(&home);
        let (subjects, files) = since(&team, 1, &scope);
        assert_eq!(subjects, ["Updated 1 checkout source", "Add interface guide"]);
        assert_eq!(files, ["guide.md"]);
        let records = scoped_history(&team, 1, &scope, Some(40));
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|entry| entry.files == ["guide.md"]));
        assert_eq!(records[0].subject, "Updated 1 checkout source");
        std::fs::write(&normal, "A new guide revision.\n")?;
        std::fs::write(&unrelated, "New root documentation.\n")?;
        assert_eq!(allowed_diff_paths(&team, &scope), ["guide.md"]);
        Ok(())
    }

    #[test]
    fn checkout_context_respects_the_configured_source_tree() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let code = temp.path().join("checkout");
        let home = code.join("data-home");
        let notes = home.join("projects/orchard");
        std::fs::create_dir_all(&notes)?;
        let source = code.join("README.md");
        let note = notes.join("overview.md");
        std::fs::write(&source, "Original checkout documentation.\n")?;
        std::fs::write(&note, "Ordinary memory fixture.\n")?;
        let ok = |args: &[&str]| assert!(git(&code, args).is_some(), "git {args:?}");
        ok(&["init", "-q"]);
        ok(&["add", "."]);
        ok(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "base",
        ]);
        std::fs::write(&source, "Updated checkout documentation.\n")?;
        std::fs::write(&note, "Updated memory fixture.\n")?;
        let scope = ProjectBoundary::new(&home);
        assert_eq!(allowed_diff_paths(&code, &scope), ["README.md"]);
        assert_eq!(
            find_changed(&code, &scope).iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(),
            ["README.md"]
        );
        assert_eq!(std::fs::read_to_string(&note)?, "Updated memory fixture.\n");
        Ok(())
    }
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/code/git.rs"]
mod tests;
