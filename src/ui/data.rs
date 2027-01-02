//! What each part of the interface shows, read from memory, and the pg
//! commands its actions run. An action is a pg command (run as a child,
//! with the project named): the same checks, the same event log, the same
//! sync as when an agent runs it, and the agents see what was done.
//!
//! Notes are read once and kept by their time and size (`Cache`): a frame,
//! a reload or the live watch reads only what changed.

use crate::note::{Kind, Note, decision_is_current};
use crate::project::{Home, Project, files, plan};
use crate::state::journal::{Did, Entry, SkillReceipt, skill_receipts};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A pg command's outcome: whether it went well, what it said.
#[derive(Clone, Debug)]
pub struct Ran {
    pub ok: bool,
    pub out: String,
}

/// Runs a pg command (this same program) for a project.
pub fn pg(exe: &Path, home: &Path, project: Option<&str>, args: &[&str]) -> Ran {
    pg_input(exe, home, project, args, None)
}

/// A pg command given a line on its input (a password, never on the
/// command line).
pub fn pg_input(exe: &Path, home: &Path, project: Option<&str>, args: &[&str], input: Option<&str>) -> Ran {
    let mut c = std::process::Command::new(exe);
    // the memory shown here, whatever the environment says
    c.env("PARAGMA_HOME", home);
    if let Some(p) = project {
        c.args(["--project", p]);
    }
    c.args(args).env("PARAGMA_SESSION", "interface");
    let run = match input {
        None => c.stdin(std::process::Stdio::null()).output(),
        Some(text) => (|| {
            use std::io::Write;
            let mut child = c
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()?;
            if let Some(mut i) = child.stdin.take() {
                let _ = writeln!(i, "{text}");
            }
            child.wait_with_output()
        })(),
    };
    match run {
        Ok(o) => Ran {
            ok: o.status.success(),
            out: format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
                .trim()
                .to_string(),
        },
        Err(e) => Ran { ok: false, out: e.to_string() },
    }
}

/// The first line of what a command said, for the status bar.
pub fn first(out: &str) -> String {
    out.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim_start_matches("pg: ").to_string()
}

#[derive(Clone, Debug)]
pub struct ProjectRow {
    pub name: String,
    pub notes: usize,
    pub open: usize,
    pub last: String,
}

pub fn projects(home: &Home) -> Vec<ProjectRow> {
    home.projects()
        .into_iter()
        .map(|p| {
            let notes = crate::project::scan::notes(&p.dir);
            let note = plan_note(&p);
            let open = plan::steps(&note).iter().filter(|s| s.open()).count();
            let last = plan::handoffs(&note)
                .first()
                .map(|h| h.heading.split(" · ").next().unwrap_or("").to_string())
                .unwrap_or_default();
            ProjectRow { name: p.name.clone(), notes: notes.len(), open, last }
        })
        .collect()
}

pub fn plan_note(p: &Project) -> Note {
    files::read_text(&p.note_file(plan::FILE)).map(|t| Note::parse(&t)).unwrap_or_default()
}

// ---------- notes, read once ----------

/// What the interface needs of a note.
#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub id: String,
    pub kind: String,
    pub title: Option<String>,
    current_decision: bool,
    decision_date: Option<i64>,
    pub due: Option<String>,
    /// The notes it links to ([[name]]), as written.
    pub links: Vec<String>,
    pub aliases: Vec<String>,
    pub cards: Vec<crate::project::attach::Card>,
}

/// Notes by path, with the time and size they were read at.
#[derive(Default)]
pub struct Cache {
    notes: HashMap<PathBuf, (i64, u64, Meta)>,
}

impl Cache {
    /// The note's meta, read again only when the file changed.
    pub fn meta(&mut self, p: &Project, f: &crate::project::scan::FileState) -> &Meta {
        use std::collections::hash_map::Entry;
        let entry = match self.notes.entry(p.dir.join(&f.rel)) {
            Entry::Occupied(found) if found.get().0 == f.mtime && found.get().1 == f.size => {
                return &found.into_mut().2;
            }
            entry => entry,
        };
        let path = entry.key();
        let text = files::read_text(path).unwrap_or_default();
        let note = Note::parse(&text);
        let kind = note.kind();
        let current_decision = kind == Kind::Decision
            && decision_is_current(note.props.text("status"), note.props.text("superseded_by").is_some());
        let decision_date = if current_decision {
            note.props.text("date").and_then(|value| {
                let at = crate::output::parse_date(value)?;
                (value.trim().get(..10) == Some(crate::output::date(at).as_str())).then_some(at)
            })
        } else {
            None
        };
        let meta = Meta {
            id: note.id().unwrap_or("-").to_string(),
            kind: kind.as_str().to_string(),
            title: note.props.text("title").map(str::to_string),
            current_decision,
            decision_date,
            due: note.props.text("due").map(str::to_string),
            links: links_in(&note.body),
            aliases: note.props.list("aliases"),
            cards: if text.contains("## Attachments") { crate::project::attach::cards(&note) } else { Vec::new() },
        };
        &entry.insert_entry((f.mtime, f.size, meta)).into_mut().2
    }
}

/// The [[links]] of a text: the name before any | or #.
pub fn links_in(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(i) = rest.find("[[") {
        let after = &rest[i + 2..];
        let Some(e) = after.find("]]") else { break };
        let inner = &after[..e];
        let name = inner.split(['|', '#']).next().unwrap_or("").trim();
        if !name.is_empty() && !name.contains('\n') && !out.iter().any(|x: &String| x == name) {
            out.push(name.to_string());
        }
        rest = &after[e + 2..];
    }
    out
}

/// A row of the notes tree.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeRow {
    /// Path in the project, with '/'; a folder ends in '/'.
    pub rel: String,
    pub depth: usize,
    pub folder: bool,
    pub title: String,
    /// The note's id and kind ("n4 note"), "" for a folder.
    pub tag: String,
    /// Notes below a folder.
    pub count: usize,
    /// Changed here after the last sync: not sent yet.
    pub unsent: bool,
    /// The other computer's version of a note both changed (name.conflict.md).
    pub conflict: bool,
}

/// The conflict copy's note: "a/b.conflict.md" is of "a/b.md".
pub fn conflict_of(rel: &str) -> Option<String> {
    rel.strip_suffix(".conflict.md").map(|s| format!("{s}.md"))
}

/// The project's folders and notes, the open folders' contents shown.
/// `synced`: when the last sync ended well (0: not connected).
pub fn tree(p: &Project, open: &HashSet<String>, cache: &mut Cache, synced: i64) -> Vec<TreeRow> {
    let notes = crate::project::scan::notes(&p.dir);
    tree_from(p, open, cache, synced, &notes, &crate::project::scan::folders(&p.dir))
}

pub fn tree_from(
    p: &Project,
    open: &HashSet<String>,
    cache: &mut Cache,
    synced: i64,
    notes: &[crate::project::scan::FileState],
    folders: &[String],
) -> Vec<TreeRow> {
    // Group by parent once. Re-filtering every file for each folder makes
    // an expanded tree quadratic in the size of a large Obsidian vault.
    #[derive(Default)]
    struct Children<'a> {
        dirs: Vec<&'a str>,
        notes: Vec<&'a crate::project::scan::FileState>,
        count: usize,
        unsent: bool,
        conflict: bool,
    }
    let mut by_parent: HashMap<&str, Children<'_>> = HashMap::new();
    let synced_ns = synced.saturating_mul(1_000_000_000);
    for f in folders {
        let rel = f.trim_end_matches('/');
        let parent = rel.rsplit_once('/').map_or("", |(p, _)| p);
        by_parent.entry(parent).or_default().dirs.push(rel);
    }
    for n in notes {
        if n.rel == plan::FILE {
            continue;
        }
        let mut parent = "";
        for (slash, _) in n.rel.match_indices('/') {
            parent = &n.rel[..slash];
            let folder = by_parent.entry(parent).or_default();
            folder.count += 1;
            folder.unsent |= synced_ns > 0 && n.mtime > synced_ns;
            folder.conflict |= conflict_of(&n.rel).is_some();
        }
        by_parent.entry(parent).or_default().notes.push(n);
    }
    let mut out = Vec::new();
    // Directory and note scans are already sorted. Keep folders before
    // notes, and never load collapsed children to build their tree rows.
    let mut stack = vec![("", 0usize, false)];
    while let Some((folder, depth, notes_only)) = stack.pop() {
        let group = by_parent.get(folder);
        if !notes_only && !folder.is_empty() {
            let rel = format!("{folder}/");
            let expanded = open.contains(&rel);
            out.push(TreeRow {
                rel,
                depth: depth - 1,
                folder: true,
                title: folder.rsplit('/').next().unwrap_or(folder).to_string(),
                tag: String::new(),
                count: group.map_or(0, |c| c.count),
                unsent: group.is_some_and(|c| c.unsent),
                conflict: group.is_some_and(|c| c.conflict),
            });
            if !expanded {
                continue;
            }
        }
        let Some(group) = group else { continue };
        if !notes_only && !group.dirs.is_empty() {
            stack.push((folder, depth, true));
            stack.extend(group.dirs.iter().rev().map(|f| (*f, depth + 1, false)));
            continue;
        }
        for n in &group.notes {
            let meta = cache.meta(p, n);
            let title = meta
                .title
                .clone()
                .unwrap_or_else(|| n.rel.rsplit('/').next().unwrap_or(&n.rel).trim_end_matches(".md").to_string());
            out.push(TreeRow {
                rel: n.rel.clone(),
                depth,
                folder: false,
                title,
                tag: format!("{} {}", meta.id, meta.kind),
                count: 0,
                unsent: synced_ns > 0 && n.mtime > synced_ns,
                conflict: conflict_of(&n.rel).is_some(),
            });
        }
    }
    out
}

/// A snapshot per reload, shared by browsing, the picker and link completion.
/// Following a note should cost one read, not a recursive directory scan.
/// Store links by relative path, never by an arbitrary path from Markdown.
#[derive(Default)]
pub struct Catalog {
    pub notes: Vec<Listing>,
    pub due: Vec<(String, String, i64)>,
    pub latest_decision: Option<(String, String, String)>,
    decisions: Vec<DecisionCard>,
    pub folders: HashMap<String, Vec<(String, String)>>,
    links: HashMap<String, Connections>,
}

struct DecisionCard {
    date: Option<i64>,
    path: String,
    title: String,
    id: String,
}

/// Lowercase once per refresh instead of allocating path/name copies for
/// every keystroke. YAML aliases work for completion as well as browsing.
pub struct Listing {
    pub rel: String,
    pub title: String,
    pub terms: Vec<String>,
}

#[derive(Default)]
pub struct Connections {
    pub from: Vec<String>,
    pub to: Vec<String>,
}

impl Catalog {
    /// Compare recorded dates and known creation order. A write that
    /// updates an existing decision cannot supply its date or make it new.
    fn choose_latest_decision(&mut self, journal: &[Entry]) {
        let mut created = HashMap::new();
        for event in journal {
            if let Did::Write { kind, id, what } = &event.did
                && kind == "decision"
                && what == "created"
            {
                let on = event.at.div_euclid(86_400) * 86_400;
                created.entry(id.as_str()).or_insert((on, event.seq));
            }
        }
        // For equally dated imports without journal evidence, the stable
        // record ID breaks ties: editing or renaming the file is irrelevant.
        let number = |item: &DecisionCard| item.id.strip_prefix('d').and_then(|id| id.parse::<u64>().ok());
        self.latest_decision = self
            .decisions
            .iter()
            .filter_map(|record| {
                let creation = created.get(record.id.as_str()).copied();
                let on = record.date.or_else(|| creation.map(|(on, _)| on))?;
                let order = creation.filter(|(day, _)| *day == on).map(|(_, seq)| seq);
                Some(((on, order), record))
            })
            .max_by(|(a, left), (b, right)| {
                a.cmp(b).then_with(|| number(left).cmp(&number(right))).then_with(|| left.id.cmp(&right.id))
            })
            .map(|(_, record)| (record.path.clone(), record.title.clone(), record.id.clone()));
    }

    pub fn build(p: &Project, notes: &[crate::project::scan::FileState], cache: &mut Cache) -> Self {
        let mut out = Self::default();
        let mut paths = HashMap::with_capacity(notes.len());
        let mut names = HashMap::new();
        let mut sources = Vec::new();
        out.notes.reserve(notes.len());
        for n in notes {
            let m = cache.meta(p, n);
            let rel = n.rel.trim_end_matches(".md");
            if let Some(d) = m.due.clone()
                && let Some(left) = crate::project::items::days_left(&d)
            {
                out.due.push((rel.to_string(), d, left));
            }
            let file = rel.rsplit('/').next().unwrap_or(rel);
            let title = m.title.clone().unwrap_or_else(|| file.to_string());
            if m.current_decision
                && m.id != "-"
                && !m.id.is_empty()
                && let Some(title) = &m.title
                && !title.trim().is_empty()
            {
                out.decisions.push(DecisionCard {
                    date: m.decision_date,
                    path: n.rel.clone(),
                    title: title.clone(),
                    id: m.id.clone(),
                });
            }
            paths.insert(rel.to_lowercase(), rel);
            if file != rel {
                names.entry(file.to_lowercase()).or_insert(rel);
            }
            if title != file {
                names.entry(title.to_lowercase()).or_insert(rel);
            }
            for alias in &m.aliases {
                names.entry(alias.to_lowercase()).or_insert(rel);
            }
            if !m.links.is_empty() {
                sources.push((rel, m.links.clone()));
            }
            if n.rel != plan::FILE {
                if let Some((folder, _)) = rel.rsplit_once('/') {
                    out.folders.entry(format!("{folder}/")).or_default().push((title.clone(), m.id.clone()));
                }
                let mut terms = vec![rel.to_lowercase()];
                if title != rel {
                    terms.push(title.to_lowercase());
                }
                terms.extend(m.aliases.iter().map(|a| a.to_lowercase()));
                out.notes.push(Listing { rel: rel.to_string(), title, terms });
            }
        }
        for (src, links) in sources {
            let mut seen = HashSet::with_capacity(links.len());
            for target in links {
                let key = target.trim_end_matches(".md").to_lowercase();
                let Some(&dest) = paths.get(&key).or_else(|| names.get(&key)) else { continue };
                if seen.insert(dest) {
                    out.links.entry(src.to_string()).or_default().to.push(dest.to_string());
                    if src != dest {
                        out.links.entry(dest.to_string()).or_default().from.push(src.to_string());
                    }
                }
            }
        }
        for items in out.folders.values_mut() {
            items.sort_by_cached_key(|(title, _)| title.to_lowercase());
        }
        out.due.sort_by_key(|x| x.2);
        out
    }

    pub fn connections(&self, rel: &str) -> Option<&Connections> {
        self.links.get(rel.trim_end_matches(".md"))
    }
}

#[cfg(all(test, paragma_local))]
pub fn links_of(p: &Project, cache: &mut Cache, rel: &str) -> (Vec<String>, Vec<String>) {
    let catalog = Catalog::build(p, &crate::project::scan::notes(&p.dir), cache);
    catalog.connections(rel).map(|links| (links.from.clone(), links.to.clone())).unwrap_or_default()
}

/// A signature of what the project's files and pg's state are now: when it
/// changes, the interface reads again (an agent wrote, a sync came in).
pub fn signature(p: &Project) -> u64 {
    signature_from(p, &crate::project::scan::notes(&p.dir), &crate::project::scan::folders(&p.dir))
}

pub fn signature_from(p: &Project, notes: &[crate::project::scan::FileState], folders: &[String]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for n in notes {
        (&n.rel, n.mtime, n.size).hash(&mut h);
    }
    for f in folders {
        f.hash(&mut h);
    }
    if let Ok(entries) = std::fs::read_dir(p.meta_dir()) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            // the index changes when pg reads; only state and notes matter
            if !name.starts_with("state") {
                continue;
            }
            if let Ok(m) = e.metadata() {
                name.hash(&mut h);
                m.len().hash(&mut h);
                m.modified().ok().hash(&mut h);
            }
        }
    }
    h.finish()
}

/// A file kept with a note.
#[derive(Clone, Debug, Default)]
pub struct FileRow {
    pub reference: Option<String>,
    pub revision: String,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    /// Path in the project.
    pub rel: String,
    pub note: String,
    pub size: u64,
    pub date: String,
    pub source: String,
    pub versions: usize,
}

#[cfg(all(test, paragma_local))]
pub fn kept_files(p: &Project, cache: &mut Cache) -> Vec<FileRow> {
    kept_files_from(p, cache, &crate::project::scan::notes(&p.dir))
}

pub fn kept_files_from(p: &Project, cache: &mut Cache, notes: &[crate::project::scan::FileState]) -> Vec<FileRow> {
    let mut out = Vec::new();
    for n in notes {
        let meta = cache.meta(p, n);
        if meta.cards.is_empty() {
            continue;
        }
        let folder = Path::new(&n.rel).parent().map(|f| f.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        for c in &meta.cards {
            let rel = if folder.is_empty() { c.name.clone() } else { format!("{folder}/{}", c.name) };
            let asset = if meta.id == "-" { None } else { crate::project::assets::from_card(&meta.id, &n.rel, c) };
            out.push(FileRow {
                reference: asset.as_ref().map(|a| a.reference.clone()),
                revision: asset.as_ref().map(|a| a.revision.clone()).unwrap_or_default(),
                title: asset.as_ref().map(|a| a.title.clone()).unwrap_or_default(),
                description: asset.as_ref().map(|a| a.description.clone()).unwrap_or_default(),
                tags: asset.as_ref().map(|a| a.tags.clone()).unwrap_or_default(),
                rel: asset.map(|a| a.display_rel).unwrap_or(rel),
                note: n.rel.trim_end_matches(".md").to_string(),
                size: c.size,
                date: c.date.clone(),
                source: c.source.clone(),
                versions: c.versions.len(),
            });
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    Work,
    Decision,
    Passed,
    Failed,
    Context,
    Skill,
    Confirmed,
    Automatic,
}

fn activity_kind(event: &Entry) -> ActivityKind {
    match &event.did {
        Did::Write { kind, .. } if kind == "decision" => ActivityKind::Decision,
        Did::Write { kind, .. } if kind == "confirm" => ActivityKind::Confirmed,
        Did::Run { passed: true, .. } => ActivityKind::Passed,
        Did::Run { passed: false, .. } => ActivityKind::Failed,
        Did::Find { .. } | Did::Picked { .. } => ActivityKind::Context,
        Did::Auto { .. } => ActivityKind::Automatic,
        _ => ActivityKind::Work,
    }
}

/// A line of the activity: when, who, what; the number pg undo takes for
/// what pg did by itself.
#[derive(Clone, Debug)]
pub struct ActRow {
    pub kind: ActivityKind,
    pub at: i64,
    pub who: String,
    pub what: String,
    pub undo: Option<i64>,
    /// pg's own (a handoff it wrote, a draft): it can be taken back.
    pub auto: bool,
    /// What it did in full (a handoff's whole text, the whole command).
    pub full: String,
}

/// What a row of the activity says in full: the text the row cuts.
fn full_text(e: &Entry) -> Option<String> {
    match &e.did {
        Did::Finish { summary } => Some(format!("handed off: {summary}")),
        Did::Step { text } => Some(format!("added a step: {text}")),
        Did::Told { text } => Some(format!("left a note: {text}")),
        Did::Run { command, passed, failing } => Some(format!(
            "ran {command}\n→ {}",
            match (*passed, *failing) {
                (true, _) => "passed".to_string(),
                (false, 0) => "failed".to_string(),
                (false, n) => format!("{n} failing"),
            }
        )),
        Did::Find { ids, .. } if !ids.is_empty() => Some(format!(
            "Sources surfaced by a lookup in this project:\n{}\nThis only records what was shown, not what was used.",
            ids.iter().map(|s| crate::output::one_line(s, 120)).collect::<Vec<_>>().join("\n")
        )),
        Did::Picked { id, .. } => Some(format!(
            "Opened after a lookup in this project's memory: {}. This is not evidence the source was applied.",
            crate::output::one_line(id, 120)
        )),
        _ => describe(e),
    }
}

fn who(e: &Entry, folders: &HashMap<String, String>) -> String {
    if e.conversation == "interface" {
        return "you".to_string();
    }
    let agent = agent_name(&e.conversation);
    match folders.get(&e.conversation).filter(|f| !f.is_empty()) {
        Some(folder) if agent.is_empty() => folder.clone(),
        Some(folder) => format!("{agent} · {folder}"),
        None if agent.is_empty() => "a conversation".into(),
        None => agent,
    }
}

/// The agent a conversation is of, from its key ("claude:…" is Claude
/// Code); "" when the key does not say.
pub fn agent_name(conversation: &str) -> String {
    let kind = conversation.split(':').next().unwrap_or("");
    match kind {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "gemini" | "agy" | "antigravity" => "Antigravity".into(),
        "opencode" => "OpenCode".into(),
        "cursor" => "Cursor".into(),
        "" => String::new(),
        k if conversation.contains(':') => k.to_string(),
        _ => String::new(),
    }
}

/// A command as a row shows it: its program without the folders before
/// it (C:\\tools\\cargo.exe test is cargo.exe test), on one line.
pub fn run_label(command: &str) -> String {
    let command = command.trim();
    let (program, rest) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
    // a program's path only: "X=1 cmd" or "a; b" start with no program
    if program.contains(['=', ';', '|', '&']) {
        return crate::output::flat(command, 60);
    }
    let program = program.trim_matches('"');
    let program = program.rsplit(['/', '\\']).next().filter(|p| !p.is_empty()).unwrap_or(program);
    crate::output::flat(&format!("{program} {rest}"), 60)
}

fn skill_activity(receipt: &SkillReceipt<'_>, folders: &HashMap<String, String>) -> ActRow {
    let outcome = if receipt.reported.is_some() {
        "Skill use reported"
    } else if receipt.opened.is_some() {
        "Skill opened"
    } else if receipt.statusless {
        "Skill advisory · opening not observed"
    } else {
        "Skill suggested · opening not observed"
    };
    let mut details = vec![
        format!("{outcome}: {}", receipt.path),
        "Scope: this project's memory".into(),
        format!("Revision: {}", receipt.revision),
    ];
    let at = crate::output::date_time;
    if let Some(when) = receipt.suggested {
        let reason = if receipt.statusless {
            "exact diagnostic match without an exit status; not recorded as a failed run"
        } else {
            "matched a recorded failure in this project"
        };
        details.push(format!("Suggested at {} · {reason}.", at(when)));
    }
    if let Some(when) = receipt.opened {
        details.push(format!("Opened at {} · the full skill was shown in this conversation.", at(when)));
    } else if receipt.suggested.is_some() {
        details.push("Paragma did not observe this revision being opened; external reads are not ruled out.".into());
    }
    if let Some((when, event)) = receipt.reported {
        details.push(format!(
            "Reported at {} · command-reported pass, run event #{event}; linked Git-visible source was unchanged.",
            at(when)
        ));
        details.push(
            "This records the caller's report and command output, not proof of application or test execution.".into(),
        );
    }
    ActRow {
        kind: ActivityKind::Skill,
        at: receipt.latest.at,
        who: who(receipt.latest, folders),
        what: format!("{outcome}: {}", receipt.path),
        undo: None,
        auto: false,
        full: details.join("\n"),
    }
}

pub fn activity(p: &Project, catalog: &mut Catalog) -> Vec<ActRow> {
    let Ok(state) = crate::state::State::open(p) else {
        catalog.choose_latest_decision(&[]);
        return Vec::new();
    };
    let now = crate::output::now();
    let journal = state.journal(now - 14 * 86_400).unwrap_or_default();
    catalog.choose_latest_decision(&journal);
    let folders = state.folders(now - 30 * 86_400).unwrap_or_default();
    let undone: Vec<i64> =
        journal.iter().filter_map(|e| if let Did::Undone { of } = e.did { Some(of) } else { None }).collect();
    let mut receipts: HashMap<_, _> =
        skill_receipts(&journal).into_iter().map(|receipt| (receipt.latest.seq, receipt)).collect();
    let mut out: Vec<ActRow> = journal
        .iter()
        .filter_map(|e| {
            if let Some(receipt) = receipts.remove(&e.seq) {
                return Some(skill_activity(&receipt, &folders));
            }
            let what = describe(e)?;
            let auto = matches!(e.did, Did::Auto { .. });
            Some(ActRow {
                kind: activity_kind(e),
                at: e.at,
                who: who(e, &folders),
                full: full_text(e).unwrap_or_else(|| what.clone()),
                what,
                undo: (auto && !undone.contains(&e.seq)).then_some(e.seq),
                auto,
            })
        })
        .collect();
    out.reverse();
    out
}

/// A local, copyable review of agent writes. Derive it from typed events
/// rather than matching human-readable strings (or copying commands,
/// prompts, secret titles and other activity into a shareable summary).
pub fn recent_changes(p: &Project) -> Vec<String> {
    let now = crate::output::now();
    let Ok(state) = crate::state::State::open(p) else { return vec!["Could not read the activity journal.".into()] };
    let Ok(events) = state.journal(now - 14 * 86_400) else {
        return vec!["Could not read the activity journal.".into()];
    };
    change_lines(&events, &state.folders(now - 30 * 86_400).unwrap_or_default(), now)
}

pub(super) fn change_lines(events: &[Entry], folders: &HashMap<String, String>, now: i64) -> Vec<String> {
    let mut lines = Vec::new();
    let mut conversations = HashSet::new();
    for event in events.iter().rev() {
        if event.conversation.is_empty() || event.conversation == "interface" {
            continue;
        }
        let what = match &event.did {
            Did::Write { .. } | Did::Edit { .. } | Did::Mv { .. } | Did::Rm { .. } | Did::Step { .. } => {
                let Some(what) = describe(event) else { continue };
                what
            }
            _ => continue,
        };
        conversations.insert(&event.conversation);
        lines.push(format!(
            "{}  ·  {}  ·  {}",
            crate::output::ago(event.at, now),
            who(event, folders),
            crate::output::one_line(&what, 180)
        ));
    }
    let count = lines.len();
    if count == 0 {
        return vec!["No agent writes recorded in the last 14 days.".into()];
    }
    lines.insert(
        0,
        format!(
            "{} in {} · last 14 days",
            crate::output::count(count as i64, "change"),
            crate::output::count(conversations.len() as i64, "conversation")
        ),
    );
    lines
}

/// Only completed steps for the most recent version named by a completed
/// step. A copyable draft, not a claim that any version was released.
pub fn release_draft(note: &Note) -> (String, Vec<String>) {
    let steps: Vec<_> = plan::steps(note).into_iter().filter(|s| s.done && !s.dropped && !s.deferred).collect();
    let Some(version) = plan::latest_done(&steps) else {
        return ("Release draft".into(), vec!["No completed steps starting with a version number yet.".into()]);
    };
    let mut title = String::new();
    let mut lines = Vec::new();
    for step in steps.into_iter().filter(|s| plan::version(&s.text).as_ref() == Some(&version)) {
        let name = plan::version_name(&step.text).unwrap_or_default();
        title = format!("Release draft · {name}");
        let text = step.text.trim();
        let short = text.trim_start_matches(&name).trim_start_matches([' ', ':', ',', ';']);
        let bullet = if short.is_empty() || short.starts_with('-') { text } else { short };
        lines.push(format!("- {bullet}"));
    }
    (title, lines)
}

/// A conversation that worked on the project lately.
#[derive(Clone, Debug)]
pub struct AgentRow {
    pub conversation: String,
    pub who: String,
    /// at work, handed off, stopped without a handoff
    pub state: AgentState,
    pub last: i64,
    /// What it did last (said for people).
    pub doing: String,
    /// Steps it has taken and not handed off.
    pub steps: Vec<usize>,
    /// What it did, newest first.
    pub did: Vec<(i64, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AgentState {
    AtWork,
    HandedOff,
    Stopped,
    Quiet,
}

/// The conversations of the last two days, the ones at work first.
pub fn agents(p: &Project) -> Vec<AgentRow> {
    let Ok(state) = crate::state::State::open(p) else { return Vec::new() };
    let now = crate::output::now();
    let journal = state.journal(now - 2 * 86_400).unwrap_or_default();
    let folders = state.folders(now - 30 * 86_400).unwrap_or_default();
    let mut by: Vec<AgentRow> = Vec::new();
    for e in &journal {
        if e.conversation == "interface" || e.conversation.is_empty() {
            continue;
        }
        let i = match by.iter().position(|a| a.conversation == e.conversation) {
            Some(i) => i,
            None => {
                by.push(AgentRow {
                    conversation: e.conversation.clone(),
                    who: who(e, &folders),
                    state: AgentState::Quiet,
                    last: 0,
                    doing: String::new(),
                    steps: Vec::new(),
                    did: Vec::new(),
                });
                by.len() - 1
            }
        };
        let a = &mut by[i];
        a.last = e.at;
        match &e.did {
            Did::Take { step } if *step > 0 && !a.steps.contains(step) => a.steps.push(*step),
            Did::Finish { .. } => a.steps.clear(),
            _ => {}
        }
        if let Some(d) = describe(e) {
            a.doing = d.clone();
            a.did.push((e.at, d));
        }
        // what it is now: handed off last, else changed things since
        a.state = match (&e.did, a.state) {
            (Did::Finish { .. }, _) => AgentState::HandedOff,
            (d, _) if d.changes() => AgentState::Stopped,
            (_, AgentState::HandedOff) => AgentState::HandedOff,
            (_, AgentState::Stopped) => AgentState::Stopped,
            _ => AgentState::Quiet,
        };
    }
    for a in &mut by {
        if a.state != AgentState::HandedOff && now - a.last < crate::kernel::conversations::QUIET {
            a.state = AgentState::AtWork;
        }
        if a.state == AgentState::HandedOff || now - a.last >= crate::kernel::conversations::HOLD {
            a.steps.clear();
        }
        a.did.reverse();
    }
    let rank = |s: AgentState| match s {
        AgentState::AtWork => 0,
        AgentState::Stopped => 1,
        AgentState::HandedOff => 2,
        AgentState::Quiet => 3,
    };
    by.sort_by(|a, b| rank(a.state).cmp(&rank(b.state)).then(b.last.cmp(&a.last)));
    by
}

/// What an event did, said for people; None for what only looked.
fn describe(e: &Entry) -> Option<String> {
    let s = |x: &str| Some(x.to_string());
    match &e.did {
        Did::Write { kind, id, what } => Some(match kind.as_str() {
            "attach" => format!("kept a file: {what}"),
            "confirm" => format!("confirmed {id}"),
            k if id.is_empty() => format!("wrote {k}"),
            k if k.contains('/') => format!("wrote {k} ({id})"),
            k => format!("wrote {k} {id} ({what})"),
        }),
        Did::Step { text } => Some(format!("added a step: {}", crate::output::one_line(text, 60))),
        Did::Finish { summary } => Some(format!("handed off: {}", crate::output::one_line(summary, 80))),
        Did::Mv { from, to } => Some(format!("moved {from} to {to}")),
        Did::Rm { what } => Some(format!("archived {what}")),
        Did::Edit { file } => Some(format!("edited {file}")),
        Did::Run { command, passed, failing } => Some(format!(
            "ran {}: {}",
            run_label(command),
            match (*passed, *failing) {
                (true, _) => "passed".to_string(),
                (false, 0) => "failed".to_string(),
                (false, n) => format!("{n} failing"),
            }
        )),
        Did::Told { text } => Some(format!("left a note: {}", crate::output::one_line(text, 70))),
        Did::Take { step } => Some(format!("took step {step}")),
        Did::Auto { .. } => Some(format!("pg by itself: {}", crate::cli::undo_describe(e))),
        Did::Undone { of } => Some(format!("took back {of}")),
        Did::Secret { title, .. } => Some(format!("kept a secret: {title}")),
        Did::Find { ids, .. } if !ids.is_empty() => {
            Some(format!("Memory lookup · {} shown", crate::output::count(ids.len() as i64, "source")))
        }
        Did::Picked { id, .. } => Some(format!("Opened a lookup source: {}", crate::output::one_line(id, 70))),
        Did::Open => s("opened the project"),
        _ => None,
    }
}

// ---------- setup: the agents on this computer ----------

/// A row of the Setup section.
#[derive(Clone, Debug)]
pub enum SetupRow {
    /// Bring everything pg set up to this version.
    UpdateAll,
    Head(&'static str),
    Agent {
        id: &'static str,
        name: &'static str,
        found: Vec<&'static str>,
        installed: bool,
        instructions: bool,
        /// None: this agent has no hooks.
        hooks: Option<bool>,
        place: String,
    },
    Mcp {
        id: &'static str,
        name: &'static str,
        on: bool,
    },
    /// What the hooks give unasked: normal, economical or manual.
    Mode(String),
    /// Who weighs the notes near a message: off, a provider or its model.
    Advisor(String),
    Doctor,
}

impl SetupRow {
    /// Rows a key does something on.
    pub fn acts(&self) -> bool {
        !matches!(self, SetupRow::Head(_))
    }
}

/// What is set up for each agent, read from the agents' own files.
pub fn setup_rows(mode: String, advisor: String) -> Vec<SetupRow> {
    let mut out = vec![SetupRow::UpdateAll, SetupRow::Head("Agents: instructions in every conversation, hooks")];
    for a in crate::agents::known() {
        let hooks = crate::agents::hooks::AGENTS
            .contains(&a.id)
            .then(|| crate::agents::hooks::installed(&crate::agents::hooks::file(a.id, None)));
        out.push(SetupRow::Agent {
            id: a.id,
            name: a.name,
            found: a.apps.clone(),
            installed: a.installed,
            instructions: crate::skills::installed(&a.global),
            hooks,
            place: crate::agents::short(&a.global),
        });
    }
    out.push(SetupRow::Mode(mode));
    out.push(SetupRow::Advisor(advisor));
    let apps: Vec<crate::agents::mcp::Client> =
        crate::agents::mcp::clients().into_iter().filter(|c| c.installed).collect();
    if !apps.is_empty() {
        out.push(SetupRow::Head("Apps: Paragma as an MCP server"));
        for c in apps {
            out.push(SetupRow::Mcp { id: c.id, name: c.name, on: crate::agents::mcp::installed(&c) });
        }
    }
    out.push(SetupRow::Head("This project"));
    out.push(SetupRow::Doctor);
    out
}

// ---------- two versions of a note side by side ----------

/// Joins two versions of a text line by line: the lines both have once,
/// where they differ both kept between markers (as git marks a clash).
pub fn two_way(mine: &str, theirs: &str, mine_name: &str, theirs_name: &str) -> (String, usize) {
    let a: Vec<&str> = mine.lines().collect();
    let b: Vec<&str> = theirs.lines().collect();
    // the longest common lines (small notes: the plain table is fine)
    let (n, m) = (a.len(), b.len());
    if n * m > 4_000_000 {
        return (format!("<<<<<<< {mine_name}\n{mine}\n=======\n{theirs}\n>>>>>>> {theirs_name}\n"), 1);
    }
    let mut l = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            l[i][j] = if a[i] == b[j] { l[i + 1][j + 1] + 1 } else { l[i + 1][j].max(l[i][j + 1]) };
        }
    }
    let mut out = String::new();
    let mut clashes = 0;
    let (mut i, mut j) = (0, 0);
    let mut ours: Vec<&str> = Vec::new();
    let mut other: Vec<&str> = Vec::new();
    let mut flush = |ours: &mut Vec<&str>, other: &mut Vec<&str>, out: &mut String| {
        if ours.is_empty() && other.is_empty() {
            return;
        }
        // only one side added lines: no clash, both kept
        if ours.is_empty() || other.is_empty() {
            for x in ours.iter().chain(other.iter()) {
                out.push_str(x);
                out.push('\n');
            }
        } else {
            clashes += 1;
            out.push_str(&format!("<<<<<<< {mine_name}\n"));
            for x in ours.iter() {
                out.push_str(x);
                out.push('\n');
            }
            out.push_str("=======\n");
            for x in other.iter() {
                out.push_str(x);
                out.push('\n');
            }
            out.push_str(&format!(">>>>>>> {theirs_name}\n"));
        }
        ours.clear();
        other.clear();
    };
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            flush(&mut ours, &mut other, &mut out);
            out.push_str(a[i]);
            out.push('\n');
            i += 1;
            j += 1;
        } else if j >= m || (i < n && l[i + 1][j] >= l[i][j + 1]) {
            ours.push(a[i]);
            i += 1;
        } else {
            other.push(b[j]);
            j += 1;
        }
    }
    flush(&mut ours, &mut other, &mut out);
    (out, clashes)
}

/// Where the program itself is, to run pg commands.
pub fn exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("pg"))
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/ui/data.rs"]
mod tests;

/// Something memory holds, for a list on Home.
pub struct Held {
    pub id: String,
    pub path: String,
    pub text: String,
    pub at: i64,
}

/// What the ids are, in their order; those gone since are left out.
fn held(project: &Project, ids: impl Iterator<Item = (String, i64)>, most: usize) -> Vec<Held> {
    let Ok(index) = crate::index::Index::open(project) else { return Vec::new() };
    let mut seen = std::collections::HashSet::new();
    ids.filter(|(id, _)| seen.insert(id.clone()))
        .filter_map(|(id, at)| {
            let (path, kind, title, text): (String, String, String, String) = index
                .db
                .query_row(
                    "SELECT c.path, c.kind, c.title, c.text FROM chunks c JOIN notes n ON n.path = c.path
                     WHERE c.ref = ?1 AND c.asks_for IS NULL AND n.status NOT IN ('superseded', 'archived')
                     ORDER BY c.rowid LIMIT 1",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .ok()?;
            // a rule or a decision says itself; an error and a note go by their title
            let text = match kind.as_str() {
                "rule" | "decision" => crate::record::plain(crate::note::Kind::parse(&kind), &text),
                _ => title,
            };
            Some(Held { id, path, text: crate::output::one_line(&text, 160), at })
        })
        .take(most)
        .collect()
}

/// The records written lately, the newest first.
pub fn learned(project: &Project, most: usize) -> Vec<Held> {
    let month = crate::output::now() - 30 * 86_400;
    let Ok(all) = crate::state::State::open(project).and_then(|s| s.journal_of("write", month)) else {
        return Vec::new();
    };
    let ids = all.into_iter().rev().filter_map(|e| match e.did {
        Did::Write { id, .. } if !id.is_empty() => Some((id, e.at)),
        _ => None,
    });
    held(project, ids, most)
}

/// The notes the hooks gave lately, the newest first.
pub fn given(project: &Project, most: usize) -> Vec<Held> {
    let Ok(state) = crate::state::State::open(project) else { return Vec::new() };
    held(project, state.given_log().into_iter().rev().map(|(at, id, _)| (id, at)), most)
}

/// How memory stands with one agent.
pub struct Link {
    pub name: String,
    pub says: String,
    /// The user has something to do.
    pub alert: bool,
}

/// Whether the agents get the memory: when each one's hooks ran here.
pub fn connected(project: &Project) -> Vec<Link> {
    use crate::agents::hooks;
    let Ok(state) = crate::state::State::open(project) else { return Vec::new() };
    let now = crate::output::now();
    let mut out = Vec::new();
    for a in crate::agents::known().into_iter().filter(|a| hooks::AGENTS.contains(&a.id)) {
        let set_up = hooks::installed(&hooks::file(a.id, None));
        let (says, alert) = match crate::cli::hook_ran(&state, a.id) {
            Some(at) => (format!("hooks ran {}", crate::output::ago(at, now)), false),
            None if set_up && a.id == "codex" => {
                ("hooks have not run here: allow them with /hooks in Codex".into(), true)
            }
            None if set_up => ("hooks are set up and have not run here yet".into(), false),
            None => continue,
        };
        out.push(Link { name: a.name.into(), says, alert });
    }
    if out.is_empty() {
        out.push(Link { name: "Agents".into(), says: "none gets this memory by itself yet".into(), alert: true });
    }
    out
}

/// What memory holds, in a few words.
pub fn holds(project: &Project) -> String {
    use crate::output::count;
    let Ok(index) = crate::index::Index::open(project) else { return String::new() };
    let of = |sql: &str| index.db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
    let records =
        |kind: &str| of(&format!("SELECT COUNT(DISTINCT ref) FROM chunks WHERE kind = '{kind}' AND ref <> ''"));
    [("rule", "rule"), ("decision", "decision"), ("error", "error"), ("note", "note")]
        .map(|(kind, name)| count(records(kind), name))
        .join(" · ")
}

/// A decision of a subject that has several in force.
#[derive(Clone, Debug, PartialEq)]
pub struct InForce {
    pub id: String,
    pub text: String,
    /// "2026-12-12"
    pub date: String,
    /// The user chose to archive it.
    pub archive: bool,
}

/// The subjects with more than one decision in force, for the user to settle.
pub fn subjects(project: &Project) -> Vec<Vec<InForce>> {
    let found = || -> anyhow::Result<Vec<Vec<InForce>>> {
        let index = crate::index::Index::open(project)?;
        let all = index.pieces_of(crate::note::Kind::Decision)?;
        let groups = crate::record::current::one_subject(&index, &crate::state::State::open(project)?)?;
        Ok(groups
            .iter()
            .map(|g| {
                g.id.split(',')
                    .filter_map(|id| all.iter().find(|p| p.id == id))
                    .map(|p| InForce {
                        id: p.id.clone(),
                        text: crate::output::one_line(&crate::record::plain(crate::note::Kind::Decision, &p.text), 200),
                        date: index.props_at(&p.path)["date"].as_str().unwrap_or("").to_string(),
                        archive: false,
                    })
                    .collect()
            })
            .collect())
    };
    found().unwrap_or_default()
}

/// What waits for the user: notes about them to confirm, subjects with
/// several decisions in force, records their messages do not bring yet.
pub fn to_settle(home: &Home, project: &Project) -> [usize; 3] {
    let guesses = crate::project::personal::recall::upkeep(home, crate::output::now()).map_or(0, |l| l.len());
    let same = crate::index::Index::open(project)
        .and_then(|i| crate::record::current::one_subject(&i, &crate::state::State::open(project)?))
        .map_or(0, |l| l.len());
    [guesses, same, crate::cli::without_a_question(project).map_or(0, |l| l.len())]
}
