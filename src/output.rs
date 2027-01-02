//! Output for agents: plain text within a token budget.

/// Tokens a text costs, roughly (3.5 characters per token).
pub fn tokens(s: &str) -> usize {
    (s.chars().count() * 2).div_ceil(7)
}

/// Collects output until the budget is spent.
pub struct Budget {
    left: usize,
    pub out: String,
}

impl Budget {
    pub fn new(tokens: usize) -> Budget {
        Budget { left: tokens, out: String::new() }
    }

    /// Whether a block fits without consuming its budget.
    pub fn fits(&self, block: &str) -> bool {
        tokens(block) <= self.left
    }

    /// Adds what the rest means nothing without, whatever is left.
    pub fn must(&mut self, block: &str) {
        self.left = self.left.max(tokens(block));
        self.add(block);
    }

    /// Adds a text that has to be known, whole or else its beginning and its
    /// end in a third of what is left: what comes next is said at the end.
    /// Whether it was whole.
    pub fn add_both_ends(&mut self, head: &str, text: &str, more: &str) -> bool {
        if self.add(&format!("{head}:\n{text}")) {
            return true;
        }
        let room = (self.left / 3 * 7 / 2).saturating_sub(head.chars().count() + more.chars().count() + 16);
        if room < 120 {
            self.add(&format!("{head}: {more}"));
            return false;
        }
        let all: Vec<char> = text.chars().collect();
        // cut between words
        let begin = (0..=room / 2).rev().find(|&i| all[i].is_whitespace()).unwrap_or(room / 2);
        let from = all.len() - room / 2;
        let end = (from..all.len()).find(|&i| all[i].is_whitespace()).unwrap_or(from);
        let (start, rest): (String, String) = (all[..begin].iter().collect(), all[end..].iter().collect());
        self.add(&format!("{head}, shortened; {more}:\n{} [...] {}", start.trim_end(), rest.trim_start()));
        false
    }

    /// Adds as much of a line as fits, from its beginning. Whether any did.
    pub fn add_start(&mut self, line: &str) -> bool {
        // (tokens() counts 3.5 characters as one)
        let most = (self.left * 7 / 2).saturating_sub(4);
        let start: String = line.chars().take(most).collect();
        !start.trim().is_empty() && self.add(&format!("{start}..."))
    }

    /// Adds the block if it fits; false when it does not.
    pub fn add(&mut self, block: &str) -> bool {
        let t = tokens(block);
        if t > self.left {
            return false;
        }
        self.left -= t;
        self.out.push_str(block);
        if !block.ends_with('\n') {
            self.out.push('\n');
        }
        true
    }
}

/// A name or path as a word of a command.
pub fn word(s: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '@' | '#' | '+' | '=' | ',');
    match s.chars().all(plain) && !s.is_empty() {
        true => s.to_string(),
        // (in quotes no shell reads a $, ` or " as its own)
        false => {
            format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`"))
        }
    }
}

/// "1 note", "2 notes".
pub fn count(n: impl Into<i64>, what: &str) -> String {
    let n = n.into();
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

/// Seconds since the epoch.
pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// A time as a UTC date: 2026-11-01.
pub fn date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    // civil date from days since 1970-01-01 (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{}-{m:02}-{d:02}", if m <= 2 { y + 1 } else { y })
}

/// "2026-11-01" as seconds since the epoch (UTC midnight).
pub fn parse_date(s: &str) -> Option<i64> {
    let given = s.trim().get(..10)?;
    let mut parts = given.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // a day no month has (February 30) would come out as one of the next
    let same = move |at: &i64| date(*at) == format!("{}-{m:02}-{d:02}", y);
    // days from civil (Howard Hinnant's algorithm)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * 86_400).filter(same)
}

/// A time as a UTC date and minute: 2026-11-01 14:10Z.
pub fn date_time(secs: i64) -> String {
    let s = secs.rem_euclid(86_400);
    format!("{} {:02}:{:02}Z", date(secs), s / 3600, s % 3600 / 60)
}

/// How long ago, for people and agents: "5 min ago", "3 h ago", "2 days ago".
pub fn ago(then: i64, now: i64) -> String {
    let d = (now - then).max(0);
    match d {
        0..60 => "just now".to_string(),
        60..3600 => format!("{} min ago", d / 60),
        3600..86_400 => format!("{} h ago", d / 3600),
        86_400..172_800 => "yesterday".to_string(),
        _ if d < 30 * 86_400 => format!("{} days ago", d / 86_400),
        _ => format!("on {}", date(then)),
    }
}

/// The first line of a text, cut to about `max` characters.
pub fn one_line(s: &str, max: usize) -> String {
    let line = s.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("");
    if line.chars().count() <= max {
        return line.to_string();
    }
    let cut: String = line.chars().take(max).collect();
    format!("{}...", cut.trim_end())
}

/// A whole text cut to about `n` bytes, its lines kept: what a model is
/// given to judge (one_line gives only the first line).
pub fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.len() <= n {
        return s.to_string();
    }
    let mut end = n;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n...", s[..end].trim_end())
}

/// A whole text on one line, at most `max` characters: a note in a list.
pub fn flat(s: &str, max: usize) -> String {
    let words: Vec<&str> =
        s.lines().map(str::trim).filter(|l| !l.starts_with('#')).flat_map(str::split_whitespace).collect();
    one_line(&words.join(" "), max)
}

/// Whether the screen is open: a line on stderr would be drawn over it.
pub static SCREEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Something the user should know, on stderr.
pub fn warn(what: &str) {
    if !SCREEN.load(std::sync::atomic::Ordering::Relaxed) {
        eprintln!("pg: {what}");
    }
}

/// With $PG_PROFILE set, how long pg has been running at a point of its
/// work, on stderr: to see where the time goes.
pub fn mark(what: &str) {
    static START: std::sync::OnceLock<(std::time::Instant, bool)> = std::sync::OnceLock::new();
    let (start, on) = START.get_or_init(|| (std::time::Instant::now(), std::env::var_os("PG_PROFILE").is_some()));
    if *on {
        eprintln!("profile {:7.1} ms  {what}", start.elapsed().as_secs_f64() * 1000.0);
    }
}

/// An error and its causes for people, in English: the system's own
/// messages come in the computer's language, so they are said by kind.
pub fn error_text(e: &anyhow::Error) -> String {
    e.chain()
        .map(|c| match c.downcast_ref::<std::io::Error>() {
            Some(io) => io_text(io),
            None => c.to_string(),
        })
        .collect::<Vec<_>>()
        .join(": ")
}

/// A system error in English, with its number.
pub fn io_text(e: &std::io::Error) -> String {
    use std::io::ErrorKind as K;
    let Some(code) = e.raw_os_error() else { return e.to_string() };
    let what = match e.kind() {
        K::NotFound => "not found",
        K::PermissionDenied => "not allowed (read-only, open in another program, or kept out by a sandbox)",
        K::AlreadyExists => "already there",
        K::StorageFull => "the disk is full",
        K::ReadOnlyFilesystem => "the disk is read-only",
        K::NotADirectory => "a part of the path is not a folder",
        K::IsADirectory => "a folder, not a file",
        K::DirectoryNotEmpty => "the folder is not empty",
        K::InvalidFilename => "a name not allowed there (or too long)",
        K::FileTooLarge => "too large",
        K::ResourceBusy => "in use by another program",
        K::TimedOut => "it took too long",
        K::Interrupted => "interrupted",
        K::ConnectionRefused => "the connection was refused",
        K::ConnectionReset | K::ConnectionAborted => "the connection was broken",
        K::NotConnected | K::NetworkUnreachable | K::HostUnreachable | K::NetworkDown => "no network",
        K::OutOfMemory => "out of memory",
        K::Unsupported => "not supported here",
        K::CrossesDevices => "cannot move across disks",
        // Windows: a file another program holds open
        _ if cfg!(windows) && matches!(code, 32 | 33) => "in use by another program",
        _ => "a system error",
    };
    format!("{what} (os error {code})")
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../unit/src/output.rs"]
mod tests;
