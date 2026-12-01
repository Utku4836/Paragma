//! How pg is used on this computer: each command an agent or a person ran,
//! by day (and for `pg write`, what it wrote), in <home>/usage.tsv. Never
//! synced, never sent anywhere; `pg doctor --usage` sums it up, so a
//! release can see which commands are used and which are not.

use crate::project::Home;
use std::collections::BTreeMap;
use std::io::Write;

/// Days kept: older lines go when the file is written past this.
const KEEP_DAYS: i64 = 180;

fn path(home: &Home) -> std::path::PathBuf {
    home.root.join("usage.tsv")
}

/// Adds one use (never fails the command it is said of).
pub fn add(home: &Home, what: &str) {
    if std::env::var_os("PARAGMA_NO_USAGE").is_some() {
        return;
    }
    let line = format!("{}\t{what}\n", crate::output::date(crate::output::now()));
    let _ = std::fs::create_dir_all(&home.root);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path(home)) {
        let _ = f.write_all(line.as_bytes());
    }
    trim(home);
}

/// Keeps the file to `KEEP_DAYS`, looked at once a day at most (the first
/// line's date).
fn trim(home: &Home) {
    let p = path(home);
    let Ok(text) = std::fs::read_to_string(&p) else { return };
    let today = crate::output::now();
    let old = |l: &str| {
        l.split('\t').next().and_then(crate::output::parse_date).is_some_and(|d| today - d > KEEP_DAYS * 86_400)
    };
    if !text.lines().next().is_some_and(old) {
        return;
    }
    let kept: String = text.lines().filter(|l| !old(l)).map(|l| format!("{l}\n")).collect();
    let _ = crate::project::files::write_atomic(&p, kept.as_bytes());
}

/// The uses of the last `days` days: command (with what it wrote) → count.
pub fn counts(home: &Home, days: i64) -> BTreeMap<String, usize> {
    let since = crate::output::now() - days * 86_400;
    let mut out = BTreeMap::new();
    for l in std::fs::read_to_string(path(home)).unwrap_or_default().lines() {
        let mut parts = l.split('\t');
        let (Some(d), Some(what)) = (parts.next(), parts.next()) else { continue };
        if crate::output::parse_date(d).is_some_and(|t| t >= since - 86_400) {
            *out.entry(what.to_string()).or_insert(0) += 1;
        }
    }
    out
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/state/usage.rs"]
mod tests;
