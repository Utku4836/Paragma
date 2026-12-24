//! A short note for the other conversations working on the project ("I am
//! changing refund.go, leave it"): pg write --tell. Each one sees it once,
//! at its next brief or pg command; one nobody has seen waits up to two weeks.

use super::{Context, USAGE, fail};
use crate::state::State;
use crate::state::journal::Did;
use anyhow::Result;

pub fn tell(cx: &Context, text: &str) -> Result<()> {
    let project = cx.need_project()?;
    let mut text = text.trim().to_string();
    let warning = super::mask_all(std::iter::once(&mut text));
    if text.is_empty() {
        return Err(fail(USAGE, "say what: pg write --tell \"...\""));
    }
    let state = State::open(project)?;
    state.record(Did::Told { text })?;
    state.touch_session(&cx.cwd.to_string_lossy())?;
    println!(
        "ok told: the other conversations here see it once, at their next pg command; the next one to come sees it if none is here"
    );
    if let Some(w) = warning {
        println!("{w}");
    }
    Ok(())
}
