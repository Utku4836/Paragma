//! Keeping secrets out of memory. Whatever is written to a note comes back
//! in every search that finds it, so API keys, tokens, private keys and
//! passwords an agent pastes are masked before the note is written, and
//! the write says so.

use regex::Regex;
use std::sync::OnceLock;

/// What replaces a secret.
pub const MASK: &str = "[secret removed]";

fn patterns() -> &'static [(&'static str, Regex)] {
    static P: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    P.get_or_init(|| {
        [
            ("a private key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(-----END [A-Z ]*PRIVATE KEY-----|$)"),
            ("an AWS access key", r"\b(AKIA|ASIA)[0-9A-Z]{16}\b"),
            ("a GitHub token", r"\b(gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,})\b"),
            ("an Anthropic key", r"\bsk-ant-[A-Za-z0-9_\-]{20,}"),
            ("an API key", r"\bsk-(proj-)?[A-Za-z0-9_\-]{20,}"),
            ("a Stripe key", r"\b(sk|rk)_live_[A-Za-z0-9]{16,}\b"),
            ("a Slack token", r"\bxox[abprs]-[A-Za-z0-9\-]{10,}"),
            ("a Google API key", r"\bAIza[0-9A-Za-z_\-]{35}\b"),
            ("an npm token", r"\bnpm_[A-Za-z0-9]{36}\b"),
            ("a JSON web token", r"\beyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}"),
            ("a password in a connection string", r"(?i)\b[a-z][a-z0-9+.\-]*://[^\s:/@]+:([^\s@/]{4,})@"),
        ]
        .into_iter()
        .map(|(what, re)| (what, Regex::new(re).expect("secret pattern")))
        .collect()
    })
}

/// `password: hunter22`, `DB_PASSWORD=...`, `API_KEY="abc..."`, `token = ...`: the value is
/// masked unless it is a placeholder (<...>, ${...}, ***, "see vault").
fn assignment() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r#"(?i)\b((?:[a-z0-9]+[_-])*(?:password|passwd|pwd|secret)|api[_-]?key|access[_-]?key|auth[_-]?token|token|private[_-]?key)\b(["']?\s*[:=]\s*["']?)([^\s"',;]{8,})"#,
        )
        .expect("assignment pattern")
    })
}

/// Don't flag arbitrary hashes, revision IDs, long paths or code. Use a
/// high-entropy value only with independent evidence of credential context.
fn opaque_assignment() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r#"(?i)(\bbearer[ \t]+|\b[a-z][a-z0-9_-]*(?:key|secret|token|credential|password|passphrase|authorization)["']?[ \t]*[:=][ \t]*["']?)([a-z0-9_.+/=-]{24,})"#,
        )
        .expect("opaque credential pattern")
    })
}

fn opaque_value(value: &str) -> bool {
    let mut freq = [0u32; 128];
    let mut classes = 0u8;
    for b in value.bytes().take(256) {
        if !b.is_ascii() {
            return false;
        }
        freq[b as usize] += 1;
        classes |= match b {
            b'A'..=b'Z' => 1,
            b'a'..=b'z' => 2,
            b'0'..=b'9' => 4,
            _ => 0,
        };
    }
    if classes != 7 || value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let len = value.len().min(256) as f64;
    let entropy: f64 = freq
        .iter()
        .filter(|n| **n > 0)
        .map(|&n| {
            let p = f64::from(n) / len;
            -p * p.log2()
        })
        .sum();
    entropy >= 3.5
}

/// The text with its secrets masked, and what kinds were found.
pub fn mask(text: &str) -> (String, Vec<&'static str>) {
    let mut out = text.to_string();
    let mut found = Vec::new();
    for (what, re) in patterns() {
        if re.is_match(&out) {
            found.push(*what);
            out = if *what == "a password in a connection string" {
                // only where the password stands: "postgres://postgres:postgres@"
                re.replace_all(&out, |c: &regex::Captures| {
                    let (whole, password) = (c.get(0).expect("the match"), c.get(1).expect("its password"));
                    let (from, to) = (password.start() - whole.start(), password.end() - whole.start());
                    format!("{}{MASK}{}", &c[0][..from], &c[0][to..])
                })
                .into_owned()
            } else {
                re.replace_all(&out, MASK).into_owned()
            };
        }
    }
    let mut assigned = false;
    if let std::borrow::Cow::Owned(redacted) = assignment().replace_all(&out, |c: &regex::Captures| {
        let value = &c[3];
        let placeholder = value.starts_with('<')
            || value.starts_with("${")
            || value.starts_with('$')
            || value.contains(MASK)
            || value.chars().all(|ch| ch == '*' || ch == 'x' || ch == 'X')
            || value.contains('[');
        if placeholder {
            c[0].to_string()
        } else {
            assigned = true;
            format!("{}{}{MASK}", &c[1], &c[2])
        }
    }) {
        out = redacted;
    }
    if assigned {
        found.push("a password or key");
    }
    // The value capture is at least 24 non-space characters. A byte
    // count is a conservative prefilter, including on multilingual text.
    if out.as_bytes().split(u8::is_ascii_whitespace).any(|part| part.len() >= 24) {
        let mut opaque = false;
        if let std::borrow::Cow::Owned(redacted) = opaque_assignment().replace_all(&out, |c: &regex::Captures| {
            if opaque_value(&c[2]) {
                opaque = true;
                format!("{}{MASK}", &c[1])
            } else {
                c[0].to_owned()
            }
        }) {
            out = redacted;
        }
        if opaque {
            found.push("an opaque credential");
        }
    }
    (out, found)
}

/// "masked 2 secrets (an AWS access key, a GitHub token): keep secrets in
/// the environment or a vault, notes only say where they are"
pub fn warning(found: &[&str]) -> Option<String> {
    if found.is_empty() {
        return None;
    }
    let mut kinds: Vec<&str> = found.to_vec();
    kinds.dedup();
    Some(format!(
        "masked {} ({}), not kept: to keep one, pg write --secret \"<title>\" <value>, then use it as $NAME in pg run",
        crate::output::count(found.len() as i64, "secret"),
        kinds.join(", ")
    ))
}

/// Notes with a key in them (written into the file outside `pg write`,
/// which masks them): their paths and what was found. The memory may go
/// to GitHub with them.
pub fn in_notes(project: &crate::project::Project) -> Vec<(String, Vec<&'static str>)> {
    let files = crate::project::scan::notes(&project.dir);
    let scan = |part: &[crate::project::scan::FileState]| {
        let mut out = Vec::new();
        for f in part {
            let Ok(text) = std::fs::read_to_string(project.dir.join(&f.rel)) else { continue };
            let (_, mut found) = mask(&text);
            if !found.is_empty() {
                found.dedup();
                out.push((f.rel.clone(), found));
            }
        }
        out
    };
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    // The daily pass in finish and doctor scans every note. Work on
    // contiguous slices and join in path order, so even the first five
    // warnings are identical. Never multiply memory use for huge notes.
    if workers == 1 || files.len() < 512 || files.iter().any(|f| f.size > 1024 * 1024) {
        return scan(&files);
    }
    std::thread::scope(|scope| {
        let pending: Vec<_> = files
            .chunks(files.len().div_ceil(workers))
            .map(|part| (part, std::thread::Builder::new().spawn_scoped(scope, move || scan(part))))
            .collect();
        pending
            .into_iter()
            .flat_map(|(part, worker)| match worker {
                Ok(handle) => handle.join().expect("note scan worker"),
                Err(_) => scan(part),
            })
            .collect()
    })
}

/// The lines that say it, for the brief's daily check and pg doctor.
pub fn in_notes_lines(project: &crate::project::Project) -> Vec<String> {
    in_notes(project)
        .into_iter()
        .take(5)
        .map(|(rel, found)| {
            format!(
                "a key in a note: {rel} ({}): keep it with pg write --secret \"<title>\" <value>, then take it out of the note",
                found.join(", ")
            )
        })
        .collect()
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/record/secrets.rs"]
mod tests;

#[cfg(test)]
mod opaque_tests {
    use super::*;

    #[test]
    fn daily_check_preserves_order_and_limits_only_displayed_warnings() {
        let d = tempfile::tempdir().unwrap();
        let project = crate::project::Project { name: "demo".into(), dir: d.path().to_owned() };
        let mut expected = vec![];
        for i in (0..520).rev() {
            let path = format!("entry-{i:03}.md");
            let text = if i % 73 == 0 {
                expected.push(path.clone());
                "örnek metin\nBearer aBcD0123_4567TestFixtureZYXwvu"
            } else {
                "örnek metin ve kısa kelimeler"
            };
            std::fs::write(project.dir.join(path), text).unwrap();
        }
        expected.reverse();
        let flagged = in_notes(&project);
        assert_eq!(flagged.iter().map(|x| &x.0).collect::<Vec<_>>(), expected.iter().collect::<Vec<_>>());
        assert!(flagged.iter().all(|x| x.1 == ["an opaque credential"]));
        let lines = in_notes_lines(&project);
        assert_eq!(lines.len(), 5);
        for (line, path) in lines.iter().zip(expected) {
            assert!(line.contains(&path));
        }
    }

    #[test]
    fn unknown_prefix_requires_context_and_entropy() {
        let sample = "aBcD0123_4567TestFixtureZYXwvu";
        for label in ["SAMPLE_SERVICE_TOKEN=", "Authorization: Bearer ", "\"ExampleCredential\":\""] {
            let (text, found) = mask(&format!("{label}{sample}"));
            assert_eq!(text, format!("{label}{MASK}"));
            assert!(!found.is_empty());
            assert_eq!(mask(&text), (text, vec![]));
        }
        for plain in [
            sample,
            "build_id=aBcD0123_4567TestFixtureZYXwvu",
            "SERVICE_TOKEN=aaaaa11111ZZZZZaaaaa11111",
            "usage: SAMPLE_KEY=$YOUR_KEY",
            "Bearer 0123456789ABCDEFabcdef0123456789",
            "note: şifre değil",
        ] {
            assert_eq!(mask(plain), (plain.to_owned(), vec![]));
        }
    }
}
