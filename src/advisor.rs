//! The advisor: a decision model that reads what the local search found near
//! a message and says which of it the agent needs. Off unless the user
//! chooses a provider (`pg setup --set memory.advisor=google`) and the
//! project has a key for it. What leaves the computer: the message, and the start of at most
//! ten notes near it. Never personal memory, never a key. Late, refused or
//! without a network, the local search decides alone.

use crate::project::Home;
use crate::project::env::Secret;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::io::Write;
use std::process::{Command, Stdio};

/// What `memory.advisor` can be.
pub const CHOICES: &[&str] = &["off", "google", "openrouter", "jev", "openai"];

/// Who runs decision models, and how it wants to be asked.
pub struct Provider {
    /// Its value of `memory.advisor`.
    pub id: &'static str,
    pub name: &'static str,
    /// Names a project may keep the key under; the title a new one gets.
    keys: &'static [&'static str],
    pub key_title: &'static str,
    /// Whether its key goes in Google's header or as a bearer token.
    googles: bool,
    url: &'static str,
    ask: &'static str,
    list: &'static str,
    shape: Shape,
    /// Its models are versions of one: the newest can be taken unasked.
    one_family: bool,
}

/// What a provider calls the text, and how it takes the questions.
#[derive(PartialEq)]
enum Shape {
    /// "input", questions by name.
    Input,
    /// "state", questions by name.
    State,
    /// "input", a list of predicates.
    Predicates,
}

pub const PROVIDERS: &[Provider] = &[
    Provider {
        id: "google",
        name: "Google Gemini",
        keys: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        key_title: "Gemini Api Key",
        googles: true,
        url: "https://generativelanguage.googleapis.com/v1beta/",
        ask: "decisions",
        list: "models?pageSize=1000",
        shape: Shape::Input,
        one_family: true,
    },
    Provider {
        id: "openrouter",
        name: "OpenRouter",
        keys: &["OPENROUTER_API_KEY"],
        key_title: "Openrouter Api Key",
        googles: false,
        url: "https://openrouter.ai/api/v1/",
        ask: "decisions",
        list: "models?output_modalities=decisions",
        shape: Shape::State,
        one_family: false,
    },
    Provider {
        id: "jev",
        name: "Jev (TypeSafe)",
        keys: &["TYPESAFE_API_KEY", "JEV_API_KEY"],
        key_title: "Typesafe Api Key",
        googles: false,
        url: "https://api.typesafe.ai/v1/",
        ask: "systemone",
        list: "models",
        shape: Shape::State,
        one_family: true,
    },
    Provider {
        id: "openai",
        name: "OpenAI",
        keys: &["OPENAI_API_KEY"],
        key_title: "Openai Api Key",
        googles: false,
        url: "https://api.openai.com/v1/",
        ask: "decisions",
        list: "models",
        shape: Shape::Predicates,
        one_family: true,
    },
];

/// OpenAI's list does not say what a model can do: the ones its decisions
/// are documented for.
const OPENAI_DECIDES: &[&str] = &["gpt-6-luna"];

/// The provider chosen in the settings; None: off.
pub fn chosen(settings: &crate::settings::Settings) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == settings.advisor)
}

/// A decision model a key may use.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub name: String,
    /// Dollars for a million tokens read, where the provider's list says it.
    pub price: Option<f64>,
}

/// Seconds an answer may take: the message waits for it.
const ANSWER: &str = "1.2";
/// Seconds a list of models may take: nothing but a window waits for it.
const LIST: &str = "2.5";
/// Characters of a message and of a note that are sent.
const MESSAGE: usize = 2000;
const NOTE: usize = 420;

impl Provider {
    pub fn key<'a>(&self, secrets: &'a [Secret]) -> Option<&'a Secret> {
        self.keys.iter().find_map(|k| secrets.iter().find(|s| s.name == *k)).filter(|s| !s.value.trim().is_empty())
    }

    /// How a project gets its key.
    pub fn give_a_key(&self) -> String {
        format!("pg -p <project> write --secret {:?}", self.key_title)
    }

    /// A key to ask it with: of the project named, or of any other.
    pub fn a_key(&self, home: &Home, first: Option<&str>) -> Option<Secret> {
        let mut projects = home.projects();
        projects.sort_by_key(|p| Some(p.name.as_str()) != first);
        let links = crate::state::links::Links::load(home);
        projects.iter().find_map(|p| self.key(&secrets(&links, p)).cloned())
    }

    /// The decision models this key may use, as the provider lists them now;
    /// of one family the newest first, else by name.
    pub fn models(&self, key: &Secret) -> Result<Vec<Model>> {
        let answer = self.call(key, self.list, None)?;
        let listed = answer["models"].as_array().or(answer["data"].as_array());
        let mut models: Vec<Model> = listed
            .context("no list of models in the answer")?
            .iter()
            .filter(|m| match self.id {
                "google" => {
                    m["supportedGenerationMethods"].as_array().is_some_and(|a| a.iter().any(|x| x == "createDecision"))
                }
                "openai" => OPENAI_DECIDES.iter().any(|d| m["id"] == **d),
                _ => true,
            })
            .filter_map(|m| {
                let name = m["id"].as_str().or(m["name"].as_str()).or(m.as_str())?;
                let price = m["pricing"]["prompt"].as_str().and_then(|p| p.parse::<f64>().ok()).map(|p| p * 1e6);
                Some(Model { name: name.trim_start_matches("models/").to_string(), price })
            })
            .filter(|m| is_a_name(&m.name))
            .collect();
        models.sort_by(|a, b| {
            let by_age = if self.one_family { version(&b.name).cmp(&version(&a.name)) } else { Ordering::Equal };
            by_age.then_with(|| a.name.trim_start_matches('~').cmp(b.name.trim_start_matches('~')))
        });
        models.dedup_by(|a, b| a.name == b.name);
        Ok(models)
    }
}

fn secrets(links: &crate::state::links::Links, project: &crate::project::Project) -> Vec<Secret> {
    let folders: Vec<std::path::PathBuf> = links.folders_of(&project.name).into_iter().map(Into::into).collect();
    crate::project::env::everywhere(project, &folders)
}

/// The projects the advisor cannot work in: it is on, and they keep no key
/// for it (each project has keys of its own).
pub fn without_a_key(home: &Home) -> Vec<String> {
    let Some(provider) = chosen(&crate::settings::Settings::load(home)) else { return Vec::new() };
    let links = crate::state::links::Links::load(home);
    let lacks = |p: &crate::project::Project| provider.key(&secrets(&links, p)).is_none();
    home.projects().into_iter().filter(lacks).map(|p| p.name).collect()
}

/// The names of some models, for a message: the first ones and how many more.
pub fn names(models: &[Model]) -> String {
    const SHOWN: usize = 12;
    let mut out = models.iter().take(SHOWN).map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ");
    match models.len() {
        0 => out.push_str("none"),
        n if n > SHOWN => out.push_str(&format!(" and {} more", n - SHOWN)),
        _ => {}
    }
    out
}

/// The model to ask: the one chosen or, of a provider with one family, the
/// newest, which is kept as the choice so that the next message need not look.
pub fn model(home: &Home, provider: &Provider, key: &Secret) -> Result<String> {
    let chosen = crate::settings::Settings::load(home).advisor_model;
    if !chosen.is_empty() {
        return Ok(chosen);
    }
    if !provider.one_family {
        bail!("no model is chosen: Settings tab, Advisor, or pg setup --set memory.advisor_model=<name>");
    }
    let newest = provider.models(key)?.into_iter().next().context("this key offers no decision model")?.name;
    crate::settings::Settings::edit(home, |s| {
        if s.advisor_model.is_empty() && s.advisor == provider.id {
            s.advisor_model = newest.clone();
        }
    })?;
    Ok(newest)
}

/// When a conversation starts: a model is there before its first message, so
/// that no message waits for the provider's list.
pub fn settle(
    home: &Home,
    project: &crate::project::Project,
    folders: &[std::path::PathBuf],
    settings: &crate::settings::Settings,
) {
    if let Some(provider) = chosen(settings)
        && settings.advisor_model.is_empty()
        && provider.one_family
        && let Some(key) = provider.key(&crate::project::env::everywhere(project, folders))
    {
        let _ = model(home, provider, key);
    }
}

// ---- how fast it answers

/// The advisor's last answers, in `<home>/advisor`: when, and the
/// milliseconds each took ("-": none in time).
const FILE: &str = "advisor";
const KEPT: usize = 20;
/// After this many in a row without an answer it is not asked for a while.
const LATE: usize = 3;
const REST: i64 = 10 * 60;

fn answers(home: &Home) -> (i64, Vec<Option<u32>>) {
    let text = std::fs::read_to_string(home.root.join(FILE)).unwrap_or_default();
    let mut words = text.split_whitespace();
    let at = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
    (at, words.map(|w| w.parse().ok()).collect())
}

/// Asks, and keeps how long the answer took.
pub fn timed<T>(home: &Home, ask: impl FnOnce() -> Result<T>) -> Result<T> {
    let started = std::time::Instant::now();
    let answer = ask();
    let took = answer.is_ok().then(|| u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX));
    let (_, mut all) = answers(home);
    all.push(took);
    let all = all.split_off(all.len().saturating_sub(KEPT));
    let words: Vec<String> = all.iter().map(|a| a.map_or("-".into(), |ms| ms.to_string())).collect();
    let _ =
        crate::safe::write(&home.root.join(FILE), format!("{} {}\n", crate::output::now(), words.join(" ")).as_bytes());
    answer
}

/// Whether it was late so often just now that messages do without it.
pub fn resting(home: &Home) -> bool {
    let (at, all) = answers(home);
    all.len() >= LATE && all.iter().rev().take(LATE).all(Option::is_none) && crate::output::now() - at < REST
}

/// "in time 14 of 20, median 640 ms"; None: not asked yet.
pub fn pace(home: &Home) -> Option<String> {
    let (_, all) = answers(home);
    let mut took: Vec<u32> = all.iter().flatten().copied().collect();
    took.sort_unstable();
    let median = took.get(took.len() / 2).map(|ms| format!(", median {ms} ms")).unwrap_or_default();
    let rest = if resting(home) { "; not asked for 10 minutes" } else { "" };
    (!all.is_empty()).then(|| format!("in time {} of {}{median}{rest}", took.len(), all.len()))
}

/// Whether a text can be a model's name (it is written to config.toml).
pub fn is_a_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '/' | ':' | '~'))
}

/// "x-decision-2.5-lite" is version 2.5.
fn version(name: &str) -> Vec<u32> {
    let part = name.split('-').find(|p| p.starts_with(|c: char| c.is_ascii_digit())).unwrap_or("");
    part.split('.').map_while(|n| n.parse().ok()).collect()
}

/// Whether the user said something to keep about them. Of 36 messages in
/// three languages it told 15 of 16 such ones, and none of the others.
const LASTING: &str = "Does the user state something lasting in this message: a wish or rule for how the agent should work, a correction of how it works, or a fact about themselves, that will still hold in later conversations and other projects (not just an instruction for the task at hand)?";

/// What the advisor says of a message, each from 0 to 1.
pub struct Advice {
    /// How likely each note holds what the message calls for, in their order.
    pub notes: Vec<f32>,
    /// How likely the user stated something lasting about themselves.
    pub lasting: f32,
}

impl Provider {
    pub fn weigh(&self, key: &Secret, model: &str, message: &str, notes: &[String]) -> Result<Advice> {
        let clean = |text: &str, most: usize| {
            let line: String = text
                .lines()
                .filter(|l| !l.starts_with('#'))
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            // masked before it is cut: half a key is not known as one
            crate::record::secrets::mask(&line).0.chars().take(most).collect::<String>()
        };
        let mut input = format!("The user of a coding agent just wrote: {:?}", clean(message, MESSAGE));
        if !notes.is_empty() {
            input.push_str("\n\nNotes from the project's memory:");
        }
        let mut questions = serde_json::Map::new();
        questions.insert("lasting".into(), json!({"type": "noul", "instructions": LASTING}));
        for (i, note) in notes.iter().enumerate() {
            input.push_str(&format!("\n[n{i}] {}", clean(note, NOTE)));
            questions.insert(
            format!("n{i}"),
            json!({"type": "noul", "instructions": format!(
                "Does note [n{i}] hold something the agent must know to answer or act on exactly this message (the thing itself, not only the same subject)?"
            )}),
        );
        }
        let body = match self.shape {
            Shape::Input => json!({"model": model, "input": input, "questions": questions}),
            Shape::State => json!({"model": model, "state": input, "questions": questions}),
            Shape::Predicates => {
                let list: Vec<Value> = questions
                    .iter()
                    .map(|(name, q)| json!({"type": "predicate", "name": name, "instructions": q["instructions"]}))
                    .collect();
                json!({"model": model, "input": input, "questions": list})
            }
        };
        let answer = self.call(key, self.ask, Some(&body))?;
        let of = |name: &str| {
            let p = match answer["answers"].as_array() {
                Some(list) => list.iter().find(|a| a["name"] == name)?["probability"].as_f64(),
                None => answer["answers"][name]["noul"].as_f64(),
            };
            p.map(|p| p as f32)
        };
        let notes = (0..notes.len()).map(|i| of(&format!("n{i}"))).collect::<Option<Vec<_>>>();
        Ok(Advice { notes: notes.context("an answer without every note")?, lasting: of("lasting").unwrap_or(0.0) })
    }

    /// One request, through curl as pg's other calls: the key goes in on its
    /// input, where no list of processes shows it.
    fn call(&self, key: &Secret, path: &str, body: Option<&Value>) -> Result<Value> {
        let quoted = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        // a test's own server, in a test build only: the key goes to it
        let url = cfg!(debug_assertions).then(|| std::env::var("PARAGMA_ADVISOR_URL").ok()).flatten();
        let url = url.unwrap_or_else(|| self.url.into());
        let mut config = format!(
            "url = {}\nheader = \"Content-Type: application/json\"\nheader = {}\nsilent\n",
            quoted(&format!("{url}{path}")),
            quoted(&format!(
                "{}{}",
                if self.googles { "x-goog-api-key: " } else { "Authorization: Bearer " },
                key.value.trim()
            )),
        );
        if let Some(body) = body {
            config.push_str(&format!("data-raw = {}\n", quoted(&body.to_string())));
        }
        let mut child = Command::new("curl")
            .args(["--config", "-", "--max-time", if body.is_some() { ANSWER } else { LIST }])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("run curl")?;
        child.stdin.take().context("curl's input")?.write_all(config.as_bytes())?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!("no answer from the advisor");
        }
        let answer: Value = serde_json::from_slice(&out.stdout).context("the advisor's answer cannot be read")?;
        if let Some(why) = answer.get("error").or(answer.get("detail")).filter(|e| !e.is_null()) {
            let why = why["message"].as_str().or(why.as_str()).unwrap_or("no reason given");
            // its words may repeat the key
            let why = crate::record::secrets::mask(&why.replace(key.value.trim(), "***")).0;
            bail!("the advisor refused: {}", crate::output::one_line(&why, 200));
        }
        Ok(answer)
    }
}
