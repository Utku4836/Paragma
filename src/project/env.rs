//! The project's env file (`<project>/<project>.env`): its secrets, kept
//! out of the notes. Every project starts with an empty one.
//!
//! ```text
//! # Npm Api
//! NPM_API=npm_AbC123...
//! ```
//!
//! A secret is written with a title (`pg write --secret "Npm Api" <value>`)
//! and only its title, its variable and the first characters of its value
//! are ever shown. `pg run` hands the variables to the commands it runs, so
//! an agent uses a key without seeing it.

use super::{Project, files};
use anyhow::Result;
use std::path::PathBuf;

const HEADER: &str = "# Secrets of this project, kept out of the notes. Paragma shows only their titles.\n\
# Add one: pg write --secret \"<title>\" <value>. Use it: pg run -- <command using $NAME>.\n";

#[derive(Clone, Debug, PartialEq)]
pub struct Secret {
    pub title: String,
    /// The variable: NPM_API.
    pub name: String,
    pub value: String,
}

impl Secret {
    /// "Npm Api ($NPM_API, npm_***)": what output may show.
    pub fn show(&self) -> String {
        format!("{} (${}, {})", self.title, self.name, preview(&self.value))
    }
}

pub fn path(project: &Project) -> PathBuf {
    project.dir.join(format!("{}.env", project.name))
}

/// Creates the empty env file of a new project.
pub fn create(project: &Project) -> Result<()> {
    let p = path(project);
    if !p.exists() {
        files::write_atomic(&p, HEADER.as_bytes())?;
        private(&p);
    }
    Ok(())
}

/// A line of the file that sets a variable: its name and value.
fn assignment(line: &str) -> Option<(&str, String)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (name, value) = line.split_once('=')?;
    let name = name.trim();
    let name = name.strip_prefix("export ").unwrap_or(name).trim();
    (!name.is_empty()).then(|| (name, unquote(value.trim())))
}

/// The title a comment right above a variable gives it: not one of the
/// file's own first lines, and not a variable commented out (its value
/// would be shown).
fn title_of(above: Option<&str>) -> Option<&str> {
    let t = above?.trim().strip_prefix('#')?.trim();
    let own = HEADER.lines().any(|h| h.trim_start_matches('#').trim() == t);
    let commented_out = t.split_once('=').is_some_and(|(name, _)| {
        let name = name.trim();
        !name.trim_start_matches("export ").contains(char::is_whitespace)
    });
    (!t.is_empty() && !own && !commented_out).then_some(t)
}

fn parse(text: &str) -> Vec<Secret> {
    let mut out: Vec<Secret> = Vec::new();
    let mut above = None;
    for line in text.lines() {
        if let Some((name, value)) = assignment(line) {
            let title = title_of(above).map(str::to_string);
            // set twice (two computers' lines joined): the last counts, as a shell has it
            match out.iter_mut().find(|s| s.name == name) {
                Some(s) => {
                    s.value = value;
                    if let Some(t) = title {
                        s.title = t;
                    }
                }
                None => out.push(Secret { title: title.unwrap_or_else(|| name.into()), name: name.into(), value }),
            }
        }
        above = Some(line);
    }
    out
}

/// The names and values a key file's text sets, the empty ones left out.
pub(crate) fn values(text: &str) -> Vec<(String, String)> {
    parse(text).into_iter().filter(|s| !s.value.is_empty()).map(|s| (s.name, s.value)).collect()
}

/// The env files a project's own code reads, in its folders.
const IN_CODE: &[&str] = &[".env", ".env.local"];

/// Each env file in the code folders that sets something.
pub fn in_code(folders: &[PathBuf]) -> Vec<(PathBuf, Vec<Secret>)> {
    folders
        .iter()
        .flat_map(|f| IN_CODE.iter().map(move |name| f.join(name)))
        .filter(|p| p.is_file())
        .filter_map(|p| {
            let text = files::read_text(&p).ok()?;
            // its comments are the code's, not titles
            let all: Vec<Secret> = parse(&text).into_iter().map(|s| Secret { title: s.name.clone(), ..s }).collect();
            let all: Vec<Secret> = all.into_iter().filter(|s| !s.value.is_empty()).collect();
            (!all.is_empty()).then_some((p, all))
        })
        .collect()
}

/// Every key of the project: its own file's, then those only the code's env
/// files have. A key is kept in one place, never copied to the other.
pub fn everywhere(project: &Project, folders: &[PathBuf]) -> Vec<Secret> {
    let mut all = load(project);
    for (_, there) in in_code(folders) {
        for s in there {
            if !all.iter().any(|a| a.name == s.name) {
                all.push(s);
            }
        }
    }
    all
}

/// Keeps a key where it already is: in the code's own env file when only
/// that has it, else in the project's. The secret, whether it is new, and
/// the file.
pub fn keep(project: &Project, folders: &[PathBuf], title: &str, value: &str) -> Result<(Secret, bool, PathBuf)> {
    let name = var_name(title);
    let own = load(project).iter().any(|s| s.title.eq_ignore_ascii_case(title.trim()) || s.name == name);
    let there = in_code(folders).into_iter().find_map(|(p, all)| {
        let s = all.into_iter().find(|s| s.name == name || s.name.eq_ignore_ascii_case(title.trim()))?;
        Some((p, s))
    });
    if let (false, Some((file, s))) = (own, there) {
        let old = files::read_text(&file)?;
        let s = Secret { value: value.to_string(), ..s };
        files::write_atomic(&file, with_value(&old, &s).as_bytes())?;
        return Ok((s, false, file));
    }
    let (s, new) = set(project, title, value)?;
    Ok((s, new, path(project)))
}

/// The file's text with a variable's new value on its line; every other
/// line as it was.
fn with_value(old: &str, s: &Secret) -> String {
    let mut text = String::new();
    let mut written = false;
    for line in old.lines() {
        if assignment(line).is_some_and(|(name, _)| name == s.name) {
            if !std::mem::replace(&mut written, true) {
                let export = if line.trim_start().starts_with("export ") { "export " } else { "" };
                text.push_str(&format!("{export}{}={}\n", s.name, quote(&s.value)));
            }
            continue;
        }
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// The keys a command line names: $NAME, ${NAME} or %NAME%.
pub fn named_in(command: &str, all: &[Secret]) -> Vec<String> {
    let whole = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
    all.iter()
        .filter(|s| {
            command.contains(&format!("${{{}}}", s.name))
                || command.contains(&format!("%{}%", s.name))
                || command
                    .match_indices(&format!("${}", s.name))
                    .any(|(i, m)| whole(command[i + m.len()..].chars().next()))
        })
        .map(|s| s.name.clone())
        .collect()
}

pub fn load(project: &Project) -> Vec<Secret> {
    files::read_text(&path(project)).map(|text| parse(&text)).unwrap_or_default()
}

/// Adds a secret, or replaces the one with the same title; every other line
/// of the file stays as it is. Returns it and whether it was new.
pub fn set(project: &Project, title: &str, value: &str) -> Result<(Secret, bool)> {
    let _lock = files::WriteLock::take(&project.meta_dir())?;
    let p = path(project);
    // (a file that cannot be read is not an empty one)
    let old = if p.exists() { files::read_text(&p)? } else { HEADER.to_string() };
    let all = parse(&old);
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let found = all.iter().find(|s| s.title.eq_ignore_ascii_case(&title));
    let (text, secret, new) = match found {
        Some(s) => {
            let s = Secret { value: value.to_string(), ..s.clone() };
            (with_value(&old, &s), s, false)
        }
        None => {
            let base = var_name(&title);
            let mut name = base.clone();
            let mut n = 2;
            while all.iter().any(|s| s.name == name) {
                name = format!("{base}_{n}");
                n += 1;
            }
            let s = Secret { title, name, value: value.to_string() };
            let text = format!("{}\n\n# {}\n{}={}\n", old.trim_end(), s.title, s.name, quote(&s.value));
            (text, s, true)
        }
    };
    files::write_atomic(&p, text.as_bytes())?;
    private(&p);
    Ok((secret, new))
}

/// "secrets: 3 (Npm Api, Stripe Live, Stripe Test): use $NAME in pg run",
/// or None for a project without secrets.
pub fn summary(project: &Project) -> Option<String> {
    let all = load(project);
    if all.is_empty() {
        return None;
    }
    let titles: Vec<&str> = all.iter().take(8).map(|s| s.title.as_str()).collect();
    let more = all.len().saturating_sub(8);
    Some(format!(
        "secrets: {} ({}{}): pg find <which> gives the $NAME to use in pg run",
        all.len(),
        titles.join(", "),
        if more > 0 { format!(", +{more}") } else { String::new() }
    ))
}

/// Words that say "a secret" rather than which one.
const GENERIC: &[&str] = &[
    "api",
    "key",
    "keys",
    "token",
    "tokens",
    "secret",
    "secrets",
    "password",
    "pass",
    "credential",
    "credentials",
    "access",
    "auth",
    "env",
    "the",
    "a",
    "for",
    "of",
    "anahtar",
    "anahtari",
    "anahtarı",
    "sifre",
    "şifre",
];

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// The secrets a query asks for: those most of whose title words it uses
/// ("stripe live key" -> Stripe Live). A query of only generic words
/// ("api keys") lists them all.
pub fn matching<'a>(secrets: &'a [Secret], query: &str) -> Vec<&'a Secret> {
    let q = words(query);
    if q.is_empty() {
        return Vec::new();
    }
    if q.iter().all(|w| GENERIC.contains(&w.as_str())) {
        return secrets.iter().collect();
    }
    let mut scored: Vec<(&Secret, f32)> = secrets
        .iter()
        .filter_map(|s| {
            let all = words(&s.title);
            let specific: Vec<&String> = all.iter().filter(|w| !GENERIC.contains(&w.as_str())).collect();
            let title: Vec<&String> = if specific.is_empty() { all.iter().collect() } else { specific };
            let hit = title.iter().filter(|w| q.contains(w)).count();
            let score = hit as f32 / title.len().max(1) as f32;
            (hit > 0 && score >= 0.5).then_some((s, score))
        })
        .collect();
    let best = scored.iter().map(|x| x.1).fold(0.0, f32::max);
    scored.retain(|x| x.1 >= best);
    scored.into_iter().map(|x| x.0).collect()
}

/// A command line with $NAME and ${NAME} of the secrets put in, the same
/// on every system (cmd would want %NAME%). Read once from left to right:
/// a $ inside a value put in is that value's own.
pub fn substitute(command: &str, secrets: &[Secret]) -> String {
    let mut out = String::with_capacity(command.len());
    let mut rest = command;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let used = secrets
            .iter()
            .filter_map(|s| {
                let after = match rest.strip_prefix('{') {
                    Some(inner) => inner.strip_prefix(s.name.as_str())?.strip_prefix('}')?,
                    None => rest
                        .strip_prefix(s.name.as_str())
                        .filter(|a| !a.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))?,
                };
                Some((s, after))
            })
            .max_by_key(|(s, _)| s.name.len());
        match used {
            Some((s, after)) => {
                out.push_str(&s.value);
                rest = after;
            }
            None => out.push('$'),
        }
    }
    out.push_str(rest);
    out
}

/// A command line for the shell with the secrets it names. sh has them as
/// variables and reads $NAME itself, whatever the value holds; it does not
/// inside single quotes, where the value is put in, quoted.
pub fn for_shell(command: &str, secrets: &[Secret]) -> String {
    // cmd knows no $NAME; the text of a <<'heredoc' follows other rules
    if cfg!(windows) || command.contains("<<") {
        return substitute(command, secrets);
    }
    let quoted: Vec<Secret> =
        secrets.iter().map(|s| Secret { value: s.value.replace('\'', r"'\''"), ..s.clone() }).collect();
    let mut out = String::with_capacity(command.len());
    let mut single = String::new();
    let (mut in_single, mut in_double, mut escaped, mut nested) = (false, false, false, false);
    let named = |rest: &str| {
        let rest = rest.strip_prefix('{').unwrap_or(rest);
        secrets.iter().any(|s| {
            rest.strip_prefix(s.name.as_str())
                .is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
        })
    };
    for (i, c) in command.char_indices() {
        if in_single {
            if c == '\'' {
                in_single = false;
                let part = std::mem::take(&mut single);
                out.push_str(&if nested { part } else { substitute(&part, &quoted) });
                out.push(c);
            } else {
                single.push(c);
            }
            continue;
        }
        // a key in "..." that is another shell's script: for that shell to read
        if c == '$' && in_double && nested && !escaped && named(&command[i + 1..]) {
            out.push('\\');
        }
        out.push(c);
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' if in_double => in_double = false,
            '"' => {
                in_double = true;
                nested = takes_a_script(&out);
            }
            '\'' if !in_double => {
                in_single = true;
                nested = takes_a_script(&out);
            }
            _ => {}
        }
    }
    out.push_str(&single); // never closed: sh says so
    out
}

/// Whether what comes next is a script of a shell's own (`sh -c '`): it has
/// the variables too and reads them itself. A value put in there would be
/// readable by every program that lists the processes.
fn takes_a_script(before: &str) -> bool {
    let line = before.trim_end_matches(['\'', '"']).rsplit([';', '&', '|', '(', '\n']).next().unwrap_or("");
    let mut words = line.split_whitespace().rev();
    words.next().is_some_and(|w| w.starts_with('-') && !w.starts_with("--") && w.ends_with('c'))
        && words.find(|w| !w.starts_with('-')).is_some_and(|w| w.rsplit('/').next().unwrap_or(w).ends_with("sh"))
}

/// Output with every secret's value replaced by its $NAME.
pub fn hide(text: &str, secrets: &[Secret]) -> String {
    let mut sorted: Vec<&Secret> = secrets.iter().filter(|s| s.value.chars().count() >= 4).collect();
    sorted.sort_by_key(|s| std::cmp::Reverse(s.value.len()));
    let mut out = text.to_string();
    for s in sorted {
        out = out.replace(&s.value, &format!("${}", s.name));
    }
    out
}

/// "Npm Api" -> NPM_API.
pub fn var_name(title: &str) -> String {
    let words: Vec<String> = title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_uppercase())
        .collect();
    let name = words.join("_");
    match name.chars().next() {
        None => "SECRET".to_string(),
        Some(c) if c.is_ascii_digit() => format!("S_{name}"),
        _ => name,
    }
}

/// The first characters of a value, enough to tell keys apart: "npm_***".
pub fn preview(value: &str) -> String {
    let n = value.chars().count();
    if n < 12 { "***".to_string() } else { format!("{}***", value.chars().take(4).collect::<String>()) }
}

fn quote(v: &str) -> String {
    if v.chars().all(|c| c.is_ascii_graphic() && !matches!(c, '"' | '\'' | '#' | '\\')) {
        v.to_string()
    } else {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r"))
    }
}

fn unquote(v: &str) -> String {
    if let Some(inner) = v.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        // Decode once. Chaining replacements turns the second slash of
        // a literal "\\n" into a newline before we can unescape the first.
        let mut value = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                value.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => value.push('\n'),
                Some('r') => value.push('\r'),
                Some(c @ ('\\' | '"')) => value.push(c),
                Some(c) => {
                    value.push('\\');
                    value.push(c);
                }
                None => value.push('\\'),
            }
        }
        return value;
    }
    if let Some(inner) = v.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        return inner.to_string();
    }
    // a comment after an unquoted value (pg quotes a value that holds a #)
    match v.find(" #") {
        Some(i) => v[..i].trim_end().to_string(),
        None => v.to_string(),
    }
}

fn private(p: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = p;
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/project/env.rs"]
mod tests;

#[cfg(test)]
mod escaping {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn literal_slashes_are_not_interpreted_twice() {
        for v in ["\\n", "C:\\new\\reports", "\\\"", "a\nb\r\n", "čış 🌎", "\\\\", ""] {
            assert_eq!(unquote(&quote(v)), v);
        }
        assert_eq!(unquote("\"\\q\""), "\\q");
        assert_eq!(unquote("'\\n'"), "\\n");
    }

    proptest! {
        #[test]
        fn env_round_trip(value in any::<String>()) {
            let serialized = quote(&value);
            prop_assert!(!serialized.contains(['\r','\n']));
            prop_assert_eq!(unquote(&serialized), value);
        }
    }
}
