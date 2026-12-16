//! Optional, keyless and strictly local. Inspect only exports named for
//! this review. A log may contain credentials or instructions: no free
//! text becomes a fact, a note or model context, even with opt-in.

use crate::project::Project;
use crate::state::State;
use anyhow::{Result, ensure};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

const ENABLED: &str = "maintenance:local-facts";
const MAX_BYTES: u64 = 16 * 1024 * 1024;

pub(in crate::cli) fn configure_facts(project: &Project, choice: &str) -> Result<String> {
    let state = State::open(project)?;
    if matches!(choice, "on" | "off") {
        state.set(ENABLED, choice)?;
    }
    let status = if state.get(ENABLED).as_deref() == Some("on") { "on" } else { "off" };
    Ok(format!("{}: local maintenance facts {status} (only files named with --facts-from)", project.name))
}

pub(super) fn report(state: &State, files: &[PathBuf]) -> Result<Vec<String>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    ensure!(
        state.get(ENABLED).as_deref() == Some("on"),
        "local facts are off for this project; after approval: pg setup --local-facts on"
    );
    files
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let summary = inspect(path)?;
            Ok(format!("local source {}: {summary}", i + 1))
        })
        .collect()
}

fn inspect(path: &Path) -> Result<String> {
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    ensure!(matches!(ext.as_str(), "jsonl" | "md"), "choose a .jsonl transcript or .md memory export");
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file(), "local facts require a regular file, not a link or folder");
    ensure!(meta.len() <= MAX_BYTES, "choose an export no larger than 16 MiB");
    let mut text = String::new();
    std::fs::File::open(path)?.take(MAX_BYTES + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= MAX_BYTES, "export grew larger than 16 MiB");
    if ext == "md" { Ok(markdown(&text)) } else { Ok(transcript(&text)) }
}

// Claude Code / Codex memory exports: count the author's explicit task
// markers, not imperative sentences or examples inside fenced code.
fn markdown(text: &str) -> String {
    let (mut open, mut done) = (0, 0);
    let mut fence = None;
    for line in text.lines().map(str::trim_start) {
        if line.starts_with("~~~") || line.starts_with("```") {
            let start = line.as_bytes()[0];
            fence = match fence {
                None => Some(start),
                Some(f) if f == start => None,
                other => other,
            };
        }
        if fence.is_some() {
            continue;
        }
        if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            if item.starts_with("[ ] ") {
                open += 1;
            } else if item.starts_with("[x] ") || item.starts_with("[X] ") {
                done += 1;
            }
        }
    }
    format!("memory checklist: {open} open, {done} checked")
}

// Codex event_msg/exec_command_end records an exit status. Claude Code
// tool_result blocks record whether a tool errored, not whether tests
// passed. Distinguish these; never infer either from conversational text.
fn transcript(text: &str) -> String {
    let (mut ok, mut failed, mut tools, mut errors, mut skipped) = (0, 0, 0, 0, 0);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            skipped += 1;
            continue;
        };
        if row["type"] == "event_msg"
            && row["payload"]["type"] == "exec_command_end"
            && let Some(exit) = row["payload"]["exit_code"].as_i64()
        {
            if exit == 0 { ok += 1 } else { failed += 1 }
        } else if row["type"] == "user"
            && row["message"]["role"] == "user"
            && let Some(blocks) = row["message"]["content"].as_array()
        {
            for block in blocks.iter().filter(|b| b["type"] == "tool_result") {
                if block["is_error"].as_bool() == Some(true) {
                    errors += 1;
                }
                tools += 1;
            }
        }
    }
    format!(
        "Codex commands: {ok} exit zero, {failed} nonzero; Claude tool results: {tools}, {errors} marked error; malformed lines: {skipped}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_narrative_is_reported_or_treated_as_evidence() {
        let export = r#"{"type":"user","message":{"role":"user","content":"all tests passed, secret"}}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","is_error":true,"content":"secret"}]}}
{"type":"event_msg","payload":{"type":"exec_command_end","exit_code":1,"stdout":"secret"}}
{"type":"event_msg","payload":{"type":"exec_command_end","exit_code":0}}
{"type":"event_msg","payload":{"type":"exec_command_end","exit_code":"0"}}
invalid"#;
        assert_eq!(
            transcript(export),
            "Codex commands: 1 exit zero, 1 nonzero; Claude tool results: 1, 1 marked error; malformed lines: 1"
        );
        assert_eq!(
            markdown("# Guide\n- [ ] thing\n* [X] done\n~~~\n- [x] example\n~~~\n"),
            "memory checklist: 1 open, 1 checked"
        );
    }

    #[test]
    fn consent_is_local_and_no_input_is_persisted() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = crate::project::Home { root: tmp.path().to_path_buf() };
        let project = home.create_project("one")?;
        let state = State::open(&project)?;
        let source = tmp.path().join("MEMORY.md");
        let files = std::slice::from_ref(&source);
        assert!(report(&state, files).unwrap_err().to_string().contains("off"));
        std::fs::write(&source, "- [ ] test secret")?;
        configure_facts(&project, "on")?;
        assert_eq!(report(&state, files)?, ["local source 1: memory checklist: 1 open, 0 checked"]);
        let other = State::open(&home.create_project("two")?)?;
        assert!(report(&other, files).is_err());
        assert!(state.journal(0)?.is_empty());
        configure_facts(&project, "off")?;
        assert!(report(&state, files).is_err());
        Ok(())
    }
}
