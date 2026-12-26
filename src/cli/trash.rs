//! pg trash: what changes to memory kept for pg undo, and emptying it.
//!
//! ```text
//! pg trash          the changes kept, how large they are
//! pg trash empty    deletes them for good (only in your own terminal)
//! ```

use crate::output::{ago, count, now};
use crate::project::Home;
use crate::safe::trash;
use crate::settings::Settings;
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    what: Option<What>,
}

#[derive(clap::Subcommand)]
enum What {
    /// Delete for good all it keeps (only in your own terminal)
    Empty,
}

/// Changes pg trash shows.
const LISTED: usize = 30;

pub fn run(home: &Home, a: Args) -> Result<()> {
    if matches!(a.what, Some(What::Empty)) {
        super::owner_only("pg trash empty deletes for good what Paragma keeps for pg undo (never a code folder)")?;
        let (n, bytes) = trash::empty(home)?;
        println!("ok the trash is empty: {} ({}) deleted for good", count(n as i64, "change"), size(bytes));
        return Ok(());
    }
    trash::adopt(home)?;
    let all = trash::entries(home);
    if all.is_empty() {
        println!("the trash is empty");
        return Ok(());
    }
    let total: u64 = all.iter().map(|e| e.header.bytes).sum();
    println!("kept for pg undo: {} ({}), newest first", count(all.len() as i64, "change"), size(total));
    for e in all.iter().rev().take(LISTED) {
        let h = &e.header;
        let what = match h.undoes {
            Some(of) if of > 0 => format!("took back {of}"),
            _ => h.summary.clone(),
        };
        let when = if h.command == trash::ADOPTED { "archived earlier".to_string() } else { ago(h.at, now()) };
        let kept = if h.bytes > 0 { format!(", {}", size(h.bytes)) } else { String::new() };
        println!("{}. {what} ({when}{kept})", h.n);
    }
    if all.len() > LISTED {
        println!("({} older)", all.len() - LISTED);
    }
    let s = Settings::load(home);
    println!(
        "kept {} days, {} MB at most (settings memory.trash_days, memory.trash_mb); take one back: pg undo <number>; delete all for good: pg trash empty",
        s.trash_days, s.trash_mb
    );
    Ok(())
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}
