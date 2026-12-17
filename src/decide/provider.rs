//! Asking the decision model: one request, many questions about one input,
//! an answer to each as probabilities. Gemini's Decisions API directly, or
//! a model on OpenRouter. The key goes to curl on its input, never on its
//! command line.
//!
//! `PARAGMA_DECIDE_FAKE=<rules.json>` answers from rules instead (tests):
//! `[{"when": "words of the question", "in": "words of the input", "yes": 0.95}]`
//! or `{"when": ..., "choice": "decision", "p": 0.93}` (`&` joins words that
//! must all be there); the first rule that matches answers, else 0.5 / the
//! first choice at 0.3. Every request is appended to `<rules.json>.log` as
//! it would have been sent.

use super::settings::Settings;
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::process::{Command, Stdio};

/// One question about the input.
#[derive(Clone, Debug)]
pub struct Question {
    pub key: String,
    /// "noul" (yes or no) or "choice".
    pub kind: &'static str,
    pub instructions: String,
    /// For a choice: (name, what it means).
    pub criteria: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// The probability of yes.
    Yes(f64),
    /// The most likely choice, its probability, and all of them.
    Choice { best: String, p: f64, all: Vec<(String, f64)> },
}

impl Answer {
    /// How sure: max(p, 1-p) for yes or no, the best one's for a choice.
    pub fn sure(&self) -> f64 {
        match self {
            Answer::Yes(p) => p.max(1.0 - p),
            Answer::Choice { p, .. } => *p,
        }
    }

    pub fn yes(&self) -> f64 {
        match self {
            Answer::Yes(p) => *p,
            Answer::Choice { .. } => 0.0,
        }
    }

    pub fn choice(&self) -> Option<(&str, f64)> {
        match self {
            Answer::Choice { best, p, .. } => Some((best, *p)),
            Answer::Yes(_) => None,
        }
    }
}

/// Answers as JSON, to keep them (the cache) and read them back.
pub fn answers_json(answers: &std::collections::HashMap<String, Answer>) -> Value {
    let mut m = Map::new();
    for (k, a) in answers {
        let v = match a {
            Answer::Yes(p) => json!({"noul": p}),
            Answer::Choice { all, .. } => {
                let probs: Map<String, Value> = all.iter().map(|(c, p)| (c.clone(), json!(p))).collect();
                json!({"probabilities": probs})
            }
        };
        m.insert(k.clone(), v);
    }
    json!({"answers": m})
}

/// Why a request did not get answers.
#[derive(Debug)]
pub enum Trouble {
    /// Local permission or routing changed; a fresh run must reconsider it.
    PolicyChanged,
    /// The project's current token budget is exhausted.
    Budget,
    /// No key, or the key was refused: nothing to do until the user acts.
    Key(String),
    /// Busy (429), down (5xx), no network: try again later.
    Later(String),
    /// The request itself was wrong: drop it.
    Bad(String),
    /// This model is not offered to this key. Try the next compatible ID.
    Model(String),
}

pub struct Reply {
    pub answers: std::collections::HashMap<String, Answer>,
    pub tokens: u64,
    pub ms: u64,
}

/// The URL and the headers for a provider; the key in a header.
fn endpoint(provider: &str, key: &str) -> (String, Vec<String>) {
    let (default, headers) = match provider {
        "openrouter" => (
            "https://openrouter.ai/api/v1/decisions",
            vec![format!("Authorization: Bearer {key}"), "X-Title: Paragma".into()],
        ),
        _ => ("https://generativelanguage.googleapis.com/v1beta/decisions", vec![format!("x-goog-api-key: {key}")]),
    };
    let url = std::env::var("PARAGMA_DECIDE_URL").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| default.into());
    (url, headers)
}

pub(super) fn catalogue(provider: &str, key: &str, page: &str, secs: u32) -> Result<Value, Trouble> {
    let (url, headers) = endpoint(provider, key);
    let Some(base) = url.strip_suffix("/decisions") else {
        return Err(Trouble::Model("custom endpoint: set a model ID with pg setup --model".into()));
    };
    let mut url = if provider == "openrouter" {
        format!("{base}/models?output_modalities=decisions")
    } else {
        format!("{base}/models?pageSize=1000")
    };
    if !page.is_empty() {
        url.push_str("&pageToken=");
        for b in page.bytes() {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    let (status, text) = request(&url, &headers, None, secs).map_err(|e| Trouble::Later(e.to_string()))?;
    match status {
        200 => serde_json::from_str(&text).map_err(|_| Trouble::Later("invalid model catalogue".into())),
        401 | 403 => Err(Trouble::Key(format!("model list refused (HTTP {status})"))),
        400 if text.contains("API_KEY_INVALID") => Err(Trouble::Key("invalid API key".into())),
        _ => Err(Trouble::Later(format!("model list unavailable (HTTP {status}); pin an ID with pg setup --model"))),
    }
}

/// A question as the API takes it.
pub fn question_json(q: &Question) -> Value {
    let mut v = json!({"type": q.kind, "instructions": q.instructions});
    if !q.criteria.is_empty() {
        let c: Map<String, Value> = q.criteria.iter().map(|(k, d)| (k.clone(), Value::String(d.clone()))).collect();
        v["criteria"] = Value::Object(c);
    }
    v
}

pub fn body(model: &str, input: &str, questions: &[Question]) -> Value {
    let mut qs = Map::new();
    for q in questions {
        qs.insert(q.key.clone(), question_json(q));
    }
    json!({"model": model, "input": input, "questions": qs})
}

/// Asks, giving up after `secs` (a hook must not hold the agent up).
pub fn ask_within(
    settings: &Settings,
    key: &str,
    input: &str,
    questions: &[Question],
    secs: u32,
) -> Result<Reply, Trouble> {
    if questions.is_empty() {
        return Ok(Reply { answers: Default::default(), tokens: 0, ms: 0 });
    }
    let mut body = body(&settings.model, input, questions);
    if let Ok(rules) = std::env::var("PARAGMA_DECIDE_FAKE")
        && !rules.is_empty()
    {
        return fake(&rules, &body, questions);
    }
    if settings.provider == "openrouter" {
        let input = body.as_object_mut().unwrap().remove("input").unwrap();
        body["state"] = input;
    }
    let started = std::time::Instant::now();
    let (url, headers) = endpoint(&settings.provider, key);
    let (code, text) = request(&url, &headers, Some(&body), secs).map_err(|e| Trouble::Later(e.to_string()))?;
    let ms = started.elapsed().as_millis() as u64;
    // Provider diagnostics can echo the key, input or configuration. Never
    // copy response text into the journal, CLI output or the brief.
    match code {
        200 => {}
        401 => return Err(Trouble::Key("HTTP 401".into())),
        400 if text.contains("API_KEY_INVALID") => return Err(Trouble::Key("invalid API key".into())),
        403 | 404 => return Err(Trouble::Model(format!("model unavailable (HTTP {code})"))),
        400 | 422 if text.to_ascii_lowercase().contains("model") => {
            return Err(Trouble::Model(format!("incompatible model (HTTP {code})")));
        }
        408 | 429 | 500..=599 | 0 => return Err(Trouble::Later(format!("HTTP {code}"))),
        _ => return Err(Trouble::Bad(format!("HTTP {code}"))),
    }
    let v: Value = serde_json::from_str(&text).map_err(|_| Trouble::Later("invalid Decision JSON".into()))?;
    let mut reply = parse(&v, questions);
    if reply.answers.len() != questions.len() {
        return Err(Trouble::Later("incomplete or invalid Decision answer".into()));
    }
    reply.ms = ms;
    Ok(reply)
}

/// The answers in a reply: `answers.<key>.noul` or `.probabilities`.
pub fn parse(v: &Value, questions: &[Question]) -> Reply {
    let mut answers = std::collections::HashMap::new();
    for q in questions {
        let a = &v["answers"][&q.key];
        let probability = |v: &Value| v.as_f64().filter(|p| (0.0..=1.0).contains(p));
        let known = |k: &str| q.criteria.iter().any(|(name, _)| name == k);
        if q.kind == "noul" {
            if let Some(p) = probability(&a["noul"]) {
                answers.insert(q.key.clone(), Answer::Yes(p));
            }
        } else if let Some(probs) = a["probabilities"].as_object() {
            let Some(mut all) = probs
                .iter()
                .map(|(k, p)| {
                    if !known(k) {
                        return None;
                    }
                    Some((k.clone(), probability(p)?))
                })
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            all.sort_by(|x, y| y.1.total_cmp(&x.1));
            if let Some((best, p)) = all.first().cloned() {
                answers.insert(q.key.clone(), Answer::Choice { best, p, all });
            }
        } else if let (Some(best), Some(p)) = (a["choice"].as_str().filter(|s| known(s)), probability(&a["confidence"]))
        {
            answers
                .insert(q.key.clone(), Answer::Choice { best: best.to_string(), p, all: vec![(best.to_string(), p)] });
        }
    }
    let tokens = v["usage"]["total_input_tokens"].as_u64().or_else(|| v["usage"]["input_tokens"].as_u64()).unwrap_or(0);
    Reply { answers, tokens, ms: 0 }
}

/// GET or POST with curl; (HTTP code, body). The key is in the config on stdin.
fn request(url: &str, headers: &[String], body: Option<&Value>, secs: u32) -> Result<(u16, String)> {
    if secs == 0 || url.chars().any(char::is_control) || headers.iter().any(|h| h.chars().any(char::is_control)) {
        bail!("invalid provider request");
    }
    let method = if body.is_some() { "POST" } else { "GET" };
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let mut config = format!(
        "url = \"{}\"\nrequest = \"{method}\"\nheader = \"Content-Type: application/json\"\nsilent\nshow-error\nwrite-out = \"\\n%{{http_code}}\"\n",
        esc(url)
    );
    for h in headers {
        config.push_str(&format!("header = \"{}\"\n", esc(h)));
    }
    if let Some(body) = body {
        config.push_str(&format!("data-binary = \"{}\"\n", esc(&body.to_string())));
    }
    let mut child = Command::new("curl")
        .args(["--disable", "--globoff", "--max-filesize", "4194304", "--config", "-", "--max-time", &secs.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("run curl (is it installed?)")?;
    {
        use std::io::Write;
        let mut input = child.stdin.take().context("curl's input")?;
        input.write_all(config.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("provider connection failed (curl exit {})", out.status.code().unwrap_or(-1));
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let (b, code) = text.rsplit_once('\n').unwrap_or(("", text.as_str()));
    let Ok(code) = code.trim().parse::<u16>() else {
        bail!("no provider status");
    };
    Ok((code, b.to_string()))
}

fn fake(rules_file: &str, body: &Value, questions: &[Question]) -> Result<Reply, Trouble> {
    use std::io::Write;
    if let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(format!("{rules_file}.log")) {
        let _ = writeln!(log, "{body}");
    }
    let rules: Vec<Value> =
        std::fs::read_to_string(rules_file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let input = body["input"].as_str().unwrap_or("").to_lowercase();
    let mut answers = std::collections::HashMap::new();
    for q in questions {
        let asked = q.instructions.to_lowercase();
        let rule = rules.iter().find(|r| {
            let when = r["when"].as_str().unwrap_or("").to_lowercase();
            let within = r["in"].as_str().unwrap_or("").to_lowercase();
            let kind_fits = if q.kind == "noul" { r["yes"].is_number() } else { r["choice"].is_string() };
            kind_fits
                && when.split('&').all(|w| asked.contains(w.trim()))
                && within.split('&').all(|w| input.contains(w.trim()))
        });
        let a = match (q.kind, rule) {
            ("noul", Some(r)) => Answer::Yes(r["yes"].as_f64().unwrap_or(0.5)),
            ("noul", None) => Answer::Yes(0.5),
            (_, Some(r)) => {
                let best = r["choice"].as_str().unwrap_or("").to_string();
                let p = r["p"].as_f64().unwrap_or(0.95);
                Answer::Choice { best: best.clone(), p, all: vec![(best, p)] }
            }
            (_, None) => {
                let best = q.criteria.first().map(|c| c.0.clone()).unwrap_or_default();
                Answer::Choice { best: best.clone(), p: 0.3, all: vec![(best, 0.3)] }
            }
        };
        answers.insert(q.key.clone(), a);
    }
    if rules.iter().any(|r| r["down"].as_bool() == Some(true)) {
        return Err(Trouble::Later("the fake provider is down".into()));
    }
    Ok(Reply { answers, tokens: (body.to_string().len() as u64 * 2) / 7, ms: 1 })
}
