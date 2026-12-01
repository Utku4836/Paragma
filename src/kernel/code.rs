//! The code expert: what the code's changes mean for the work. Callers a
//! change left as they were (seen in the background after a command,
//! cli/look.rs, and said at the next one), and notes whose code is gone or
//! changed its signature (the sleep path looked).

use super::{Facts, Hint};

/// The reason the sleep path gives a skill naming code that is gone; the
/// code follows.
pub const SKILL_GONE: &str = "a skill naming code that is gone: ";

/// Notes whose code is gone or changed its signature (the last sleep
/// looked): named once, the reasons in pg doctor and pg read. Skills naming
/// code that is gone: each with that code, to update or remove.
pub fn outdated(f: &Facts) -> Vec<Hint> {
    let (skills, notes): (Vec<_>, Vec<_>) = f.outdated.iter().partition(|(_, why)| why.starts_with(SKILL_GONE));
    let mut out = Vec::new();
    if !notes.is_empty() {
        let ids: Vec<&str> = notes.iter().take(6).map(|(i, _)| i.as_str()).collect();
        let more = notes.len().saturating_sub(6);
        out.push(Hint {
            key: format!("outdated:{}", notes.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>().join(",")),
            weight: 60,
            text: format!(
                "may be outdated (their code is gone or its signature changed): {}{} (pg read <id> says why; still right: pg write --confirm <id>)",
                ids.join(", "),
                if more > 0 { format!(" +{more}") } else { String::new() }
            ),
            why: "the code a note names changed in a way that matters".into(),
        });
    }
    for (path, why) in skills.iter().take(3) {
        out.push(Hint {
            key: format!("outdated:{path}:{why}"),
            weight: 60,
            text: format!(
                "{path}: {}; update the skill to the code as it is now, or pg rm it",
                why.trim_end()
            ),
            why: "a skill names code that is not there any more".into(),
        });
    }
    out
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/kernel/code.rs"]
mod tests;
