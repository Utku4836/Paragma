//! Opt-in test and analysis reports. Never infer a pass from a report left
//! behind by a previous run or from a truncated document. Decode first, then
//! redact: XML entities or JSON escapes may hide part of a secret.
use super::parse::{Counts, Parsed};
use crate::project::env::{Secret, hide};
use anyhow::{Context, Result, bail, ensure};
use quick_xml::{Reader, events::Event};
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_FAILURES: usize = 5_000;
const MAX_ERRORS: usize = 5;

pub struct Pending {
    path: PathBuf,
    prior: Option<(SystemTime, u64)>,
}

impl Pending {
    pub fn new(cwd: &Path, relative: &Path) -> Result<Self> {
        ensure!(
            relative.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)),
            "--report needs a relative path below the working folder"
        );
        let path = cwd.join(relative);
        let prior = match std::fs::metadata(&path) {
            Ok(m) => {
                ensure!(m.is_file(), "--report needs a regular file");
                Some((m.modified()?, m.len()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path, prior })
    }

    pub fn read(self, cwd: &Path, secrets: &[Secret]) -> Result<Parsed> {
        let path = self.path.canonicalize().context("command did not produce the report")?;
        ensure!(path.starts_with(cwd.canonicalize()?), "report outside working folder");
        ensure!(path.is_file(), "not a report file");
        let f = std::fs::File::open(path)?;
        let meta = f.metadata()?;
        ensure!(Some((meta.modified()?, meta.len())) != self.prior, "report was not updated by the command");
        let mut text = String::new();
        f.take(MAX_BYTES + 1).read_to_string(&mut text)?;
        ensure!(text.len() as u64 <= MAX_BYTES, "report exceeds 16 MiB");
        let text = text.trim_start_matches('\u{feff}').trim_start();
        let mut parsed = if text.starts_with('<') { junit(text)? } else { sarif(text)? };
        for line in parsed.failed.iter_mut().chain(&mut parsed.errors) {
            let (masked, _) = crate::record::secrets::mask(&hide(line, secrets));
            *line = masked.chars().map(|c| if c.is_control() { ' ' } else { c }).take(300).collect();
        }
        Ok(parsed)
    }
}

#[derive(Default)]
struct Case {
    id: String,
    failure: Option<String>,
    skipped: bool,
}

fn junit(text: &str) -> Result<Parsed> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().expand_empty_elements = true;
    let mut out = Parsed::default();
    let mut counts = Counts { tool: "JUnit", ..Default::default() };
    let mut case: Option<Case> = None;
    let mut suites: Vec<String> = Vec::new();
    // Some producers set suite counters without writing all the cases.
    // Never treat an omitted failure as a clean report.
    let mut failures_expected = Vec::new();
    let mut depth = 0usize;
    let mut root = false;
    let mut in_failure = false;
    loop {
        match reader.read_event().map_err(|_| anyhow::anyhow!("invalid JUnit XML"))? {
            Event::Start(node) => {
                let name = node.local_name();
                if depth == 0 {
                    ensure!(!root && matches!(name.as_ref(), b"testsuite" | b"testsuites"), "expected JUnit XML");
                    root = true;
                }
                depth += 1;
                ensure!(depth <= 128, "JUnit nesting limit exceeded");
                let attr = |key| -> Result<Option<String>> {
                    node.try_get_attribute(key)
                        .context("invalid JUnit attribute")?
                        .map(|a| a.unescape_value().map(|v| v.into_owned()))
                        .transpose()
                        .context("invalid JUnit entity")
                };
                if matches!(name.as_ref(), b"testsuites" | b"testsuite") {
                    let counter = |key| -> Result<usize> {
                        Ok(attr(key)?
                            .map(|v| v.parse::<usize>())
                            .transpose()
                            .context("invalid JUnit counter")?
                            .unwrap_or(0))
                    };
                    let n = counter("failures")?.max(counter("errors")?);
                    failures_expected.push((counts.failed, n));
                }
                match name.as_ref() {
                    b"testsuite" => suites.push(attr("name")?.unwrap_or_default()),
                    b"testcase" => {
                        ensure!(case.is_none() && !suites.is_empty(), "misplaced JUnit test case");
                        let name = attr("name")?.filter(|v| !v.is_empty()).context("unnamed JUnit test case")?;
                        let class = attr("classname")?.filter(|v| !v.is_empty());
                        let scope = class.as_ref().or_else(|| suites.last()).filter(|s| !s.is_empty());
                        ensure!(name.len() + scope.map_or(0, |s| s.len()) <= 4096, "JUnit case identifier too long");
                        let id = match scope {
                            Some(s) => format!("{s}::{name}"),
                            None => name,
                        };
                        case = Some(Case { id, ..Default::default() });
                    }
                    b"failure" | b"error" => {
                        let c = case.as_mut().context("JUnit failure outside a test case")?;
                        if c.failure.is_none() {
                            c.failure = Some(attr("message")?.unwrap_or_default());
                        }
                        in_failure = true;
                    }
                    b"skipped" => {
                        if let Some(c) = &mut case {
                            c.skipped = true;
                        }
                    }
                    _ => {}
                }
            }
            Event::End(node) => {
                depth = depth.checked_sub(1).context("unbalanced JUnit XML")?;
                if matches!(node.local_name().as_ref(), b"testsuites" | b"testsuite") {
                    let (start, n) = failures_expected.pop().context("unbalanced JUnit suite")?;
                    ensure!(counts.failed - start >= n, "JUnit reports failures without matching test cases");
                }
                match node.local_name().as_ref() {
                    b"testsuite" => {
                        suites.pop();
                    }
                    b"failure" | b"error" => in_failure = false,
                    b"testcase" => {
                        let case = case.take().context("missing JUnit test case")?;
                        if let Some(msg) = case.failure {
                            ensure!(counts.failed < MAX_FAILURES, "too many JUnit failures");
                            counts.failed += 1;
                            if out.errors.len() < MAX_ERRORS {
                                out.errors.push(format!("{}: {}", case.id, msg.trim()));
                            }
                            out.failed.push(case.id);
                        } else if case.skipped {
                            counts.skipped += 1;
                        } else {
                            counts.passed += 1;
                        }
                    }
                    _ => {}
                }
            }
            Event::DocType(_) => bail!("unsupported JUnit document type"),
            Event::Text(t) if depth == 0 => ensure!(t.iter().all(u8::is_ascii_whitespace), "text outside JUnit XML"),
            Event::Text(t) if in_failure => {
                if let Some(msg) = case.as_mut().and_then(|c| c.failure.as_mut()).filter(|m| m.trim().is_empty()) {
                    *msg = t.unescape().context("invalid JUnit text")?.into_owned();
                }
            }
            Event::CData(t) if in_failure => {
                if let Some(msg) = case.as_mut().and_then(|c| c.failure.as_mut()).filter(|m| m.trim().is_empty()) {
                    *msg = String::from_utf8_lossy(&t).into_owned();
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    ensure!(root && depth == 0 && case.is_none(), "incomplete JUnit XML");
    ensure!(counts.passed + counts.skipped + counts.failed > 0, "no JUnit test cases");
    out.passed = counts.passed;
    out.counts = Some(counts);
    Ok(out)
}

// SARIF results are diagnostics, not tests. In particular, a warning or a
// suppressed result is not a failed test, nor does an empty log prove tests ran.
fn sarif(text: &str) -> Result<Parsed> {
    let value: Value = serde_json::from_str(text).context("invalid JSON report")?;
    ensure!(value["version"] == "2.1.0", "expected SARIF 2.1.0");
    let runs = value["runs"].as_array().filter(|a| !a.is_empty()).context("no SARIF runs")?;
    let mut out = Parsed::default();
    for run in runs {
        ensure!(
            !run["invocations"].as_array().is_some_and(|list| list.iter().any(|i| i["executionSuccessful"] == false)),
            "SARIF tool execution failed"
        );
        let rules = run.pointer("/tool/driver/rules").and_then(Value::as_array);
        let by_id: HashMap<_, _> = rules.into_iter().flatten().filter_map(|r| Some((r["id"].as_str()?, r))).collect();
        let results = run["results"].as_array().context("no SARIF results")?;
        for finding in results {
            ensure!(finding.is_object(), "invalid SARIF result");
            let suppressed = finding["suppressions"].as_array().is_some_and(|items| {
                items.iter().any(|s| s.is_object() && (s.get("status").is_none() || s["status"] == "accepted"))
            });
            if suppressed
                || finding["baselineState"] == "absent"
                || matches!(finding["kind"].as_str(), Some("pass" | "notApplicable"))
            {
                continue;
            }
            let rule = finding["ruleIndex"]
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| rules?.get(i))
                .or_else(|| by_id.get(finding["ruleId"].as_str()?).copied());
            let level = finding["level"]
                .as_str()
                .or_else(|| rule?.pointer("/defaultConfiguration/level")?.as_str())
                .unwrap_or("warning");
            ensure!(matches!(level, "error" | "warning" | "note" | "none"), "unknown SARIF level");
            if level != "error" {
                continue;
            }
            let id = finding["ruleId"].as_str().or_else(|| rule?["id"].as_str()).unwrap_or("SARIF");
            let location = &finding["locations"][0]["physicalLocation"];
            let file = location["artifactLocation"]["uri"].as_str().unwrap_or("unknown");
            let msg = finding["message"]["text"]
                .as_str()
                .or_else(|| finding["message"]["markdown"].as_str())
                .unwrap_or("error");
            let line = location["region"]["startLine"].as_u64().unwrap_or(1);
            out.errors.push(format!("{file}:{line}: {id}: {msg}"));
            if out.errors.len() == MAX_ERRORS {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junit_uses_cases_once_and_masks_after_decoding() {
        let dir = tempfile::tempdir().unwrap();
        let report = Pending::new(dir.path(), Path::new("nested.xml")).unwrap();
        let xml = r#"<?xml version="1.0"?>
        <testsuites failures="1">
         <testsuite name="top"><testsuite name="nested" errors="1">
          <testcase name="gone"><skipped/></testcase>
          <testcase name="ok"/>
          <testcase classname="Crud" name="write &amp; lock"><failure><![CDATA[bad
value]]></failure><failure message="again"/></testcase>
          <testcase name="red&#97;cted"><error message="a red&#97;cted token"/></testcase>
         </testsuite></testsuite>
        </testsuites>"#;
        std::fs::write(dir.path().join("nested.xml"), xml).unwrap();
        let secret = Secret { name: "TOKEN".into(), title: "Token".into(), value: "redacted".into() };
        let out = report.read(dir.path(), &[secret]).unwrap();
        assert_eq!(out.counts, Some(Counts { tool: "JUnit", passed: 1, failed: 2, skipped: 1 }));
        assert_eq!(out.failed, ["Crud::write & lock", "nested::$TOKEN"]);
        assert_eq!(out.errors, ["Crud::write & lock: bad value", "nested::$TOKEN: a $TOKEN token"]);
    }

    #[test]
    fn rejects_incomplete_and_misleading_reports() {
        for xml in [
            "<testsuites/>",
            "<testsuite><testcase name='passed'/>",
            "<testsuite failures='1'><testcase name='passed'/></testsuite>",
            "<!DOCTYPE testsuite><testsuite><testcase name='passed'/></testsuite>",
            "<testsuite><testcase name='passed'/></testsuite>junk",
            "<testsuite><failure/></testsuite>",
        ] {
            assert!(junit(xml).is_err(), "{xml}");
        }
        for json in [
            "{}",
            r#"{"version":"2.1.0","runs":[{}]}"#,
            r#"{"version":"2.1.0","runs":[{"results":[],"invocations":[{"executionSuccessful":false}]}]}"#,
        ] {
            assert!(sarif(json).is_err(), "{json}");
        }
        assert!(Pending::new(Path::new("."), Path::new("../file")).is_err());
    }

    #[test]
    fn sarif_resolves_rule_levels_keeps_locations_and_never_invents_tests() {
        let log = r#"{"version":"2.1.0","runs":[
          {"tool":{"driver":{"rules":[{"id":"P1","defaultConfiguration":{"level":"error"}}]}},
            "results":[
              {"ruleIndex":0,"message":{"text":"bad"},"locations":[{"physicalLocation":{"artifactLocation":{"uri":"a.rs"},"region":{"startLine":7}}}]},
              {"ruleId":"P1","message":{"markdown":"second"}},
              {"ruleIndex":0,"level":"warning"},
              {"level":"error","suppressions":[{"status":"accepted"}]},
              {"level":"error","baselineState":"absent"}]},
          {"results":[{"level":"error","suppressions":[{"status":"rejected"}]}]}
        ]}"#;
        let out = sarif(log).unwrap();
        assert_eq!(out.errors, ["a.rs:7: P1: bad", "unknown:1: P1: second", "unknown:1: SARIF: error"]);
        assert!(out.counts.is_none() && out.failed.is_empty() && out.passed == 0);
    }
}
