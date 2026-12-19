//! Directional, owner-configured, device-local bridges. A receiving project
//! stores (source, revision, permissions), never a copy of the source text.
//! No transitive traversal or User/attachment/control file permissions.
use crate::{
    cli::Context,
    index::Index,
    note::{Kind, Note},
    output::{Budget, one_line},
    project::{Home, Project, check_name, files::digest},
    remote::local::{shareable_path, stable_project_indexed},
    state::State,
};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "local-bridge:v1:";
const INSTANCE: &str = "local-bridge-instance:v1";
const CAP: i64 = 32;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(super) enum View {
    Graph,
    Brief,
    Find,
}
#[derive(Serialize, Deserialize)]
struct Grant {
    source: String,
    instance: String,
    path: String,
    id: String,
    digest: String,
    views: Vec<View>,
}

fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    (2..=20).contains(&b.len())
        && matches!(b[0], b'n' | b'd' | b'e')
        && b[1] != b'0'
        && b[1..].iter().all(u8::is_ascii_digit)
}
fn actual(home: &Home, name: &str) -> Result<Project> {
    check_name(name)?;
    ensure!(!name.eq_ignore_ascii_case("user"), "User is never a project bridge");
    let p = home.project(name).context("project does not exist")?;
    let base = home.projects_dir().canonicalize()?;
    ensure!(p.dir.canonicalize()? == base.join(name), "expected a direct, unaliased project");
    let meta = p.meta_dir();
    // A restored checkout may not have any device state yet. A missing
    // registry is not a grant. Never accept a redirected registry.
    match meta.symlink_metadata() {
        Ok(md) => {
            ensure!(md.is_dir() && meta.canonicalize()? == base.join(name).join(".pg"), "expected local project state")
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    match p.state_path().symlink_metadata() {
        Ok(md) => {
            ensure!(
                md.is_file() && p.state_path().canonicalize()? == base.join(name).join(".pg").join("state.db"),
                "expected a local project registry"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                ensure!(md.nlink() == 1, "expected a single local project registry");
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(p)
}
fn snapshot(source: &Project, ix: &Index, path: &str, id: &str) -> Result<(Note, String)> {
    shareable_path(path)?;
    let raw = stable_project_indexed(source, path, ix)?.context("source not available")?;
    let note = Note::parse(&raw);
    if let Some(ty) = note.props.get("type") {
        ensure!(
            matches!(ty, crate::note::Value::Text(t) if ["note","decision","error"].iter().any(|known| t.trim().eq_ignore_ascii_case(known))),
            "only ordinary notes, decisions and errors can cross a project bridge"
        );
    }
    ensure!(
        !raw.trim_start_matches('\u{feff}').starts_with("<!-- paragma:remote-user"),
        "User records cannot cross a project bridge"
    );
    ensure!(
        note.id() == Some(id) && matches!(note.kind(), Kind::Note | Kind::Decision | Kind::Error),
        "record changed"
    );
    ensure!(note.kind().id_prefix() as u8 == id.as_bytes()[0], "record ID and kind do not match");
    ensure!(
        crate::project::attach::cards(&note).is_empty() && crate::record::secrets::mask(&raw).1.is_empty(),
        "attachment and credential material cannot cross a bridge"
    );
    Ok((note, digest(raw.as_bytes())))
}
fn read_instance(p: &Project) -> Result<Option<String>> {
    let conn = Connection::open_with_flags(p.state_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(conn.query_row("SELECT value FROM meta WHERE key=?1", [INSTANCE], |r| r.get(0)).optional()?)
}
fn source_instance(p: &Project) -> Result<String> {
    let state = State::open(p)?;
    if let Some(id) = state.get(INSTANCE) {
        return Ok(id);
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("could not allocate a project identity"))?;
    let id = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    state.claim(INSTANCE, &id)?;
    state.get(INSTANCE).context("could not bind the local project identity")
}
pub(super) fn change(cx: &Context, p: &Project, other: &str, id: &str, views: Option<&[View]>) -> Result<()> {
    ensure!(valid_id(id), "specify an ordinary note, decision or error ID");
    let source = actual(&cx.home, &p.name)?;
    let dest = actual(&cx.home, other)?;
    ensure!(source.dir.canonicalize()? != dest.dir.canonicalize()?, "select a different destination project");
    let key = format!("{PREFIX}{}:{id}", p.name);
    let state = State::open(&dest)?;
    let Some(views) = views else {
        state.conn().execute("DELETE FROM meta WHERE key=?1", [&key])?;
        println!("revoked: {}:{id} → {other}", p.name);
        return Ok(());
    };
    let ix = Index::open(&source)?;
    let row = ix.note_by_ref(id)?.context("unknown source record")?;
    ensure!(row.id == id, "select an exact source record ID");
    let (_, stamp) = snapshot(&source, &ix, &row.path, id)?;
    let views = if views.is_empty() { vec![View::Graph] } else { views.to_vec() };
    let grant = Grant {
        source: p.name.clone(),
        instance: source_instance(&source)?,
        path: row.path,
        id: id.into(),
        digest: stamp,
        views,
    };
    let json = serde_json::to_string(&grant)?;
    let changed = state.conn().execute(
        "INSERT INTO meta(key,value) SELECT ?1,?2 WHERE EXISTS(SELECT 1 FROM meta WHERE key=?1)
        OR (SELECT count(*) FROM meta WHERE key GLOB 'local-bridge:v1:*') < ?3
        ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, json, CAP],
    )?;
    ensure!(changed == 1, "destination has reached its local bridge limit");
    println!("shared {}:{id} → {other}; exact revision, read-only, this device", p.name);
    Ok(())
}

pub(super) fn incoming(home: &Home, p: &Project, view: View, query: Option<&str>, limit: usize) -> Result<Vec<String>> {
    let p = actual(home, &p.name)?;
    if !p.state_path().is_file() {
        return Ok(Vec::new());
    }
    let conn = Connection::open_with_flags(p.state_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare("SELECT value FROM meta WHERE key GLOB 'local-bridge:v1:*' ORDER BY key LIMIT ?1")?;
    let grants = stmt.query_map([CAP], |r| r.get::<_, String>(0))?;
    let terms: Vec<String> = query.unwrap_or("").split_whitespace().take(16).map(str::to_lowercase).collect();
    let mut found = Vec::new();
    // Source membership is refreshed once for this lookup, not once per grant.
    let mut sources = std::collections::HashMap::<String, (Project, String, Index)>::new();
    for raw in grants {
        let Ok(g) = serde_json::from_str::<Grant>(&raw?) else { continue };
        if !g.views.contains(&view) || !valid_id(&g.id) || g.source.eq_ignore_ascii_case(&p.name) {
            continue;
        }
        let (source, instance, ix) = match sources.entry(g.source) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let Ok(source) = actual(home, e.key()) else { continue };
                let Ok(Some(instance)) = read_instance(&source) else { continue };
                if g.instance != instance {
                    continue;
                }
                let Ok(ix) = Index::open(&source) else { continue };
                e.insert((source, instance, ix))
            }
        };
        if g.instance != *instance {
            continue;
        }
        let Ok((n, stamp)) = snapshot(source, ix, &g.path, &g.id) else { continue };
        if stamp != g.digest {
            continue;
        }
        if n.kind() == Kind::Decision
            && !crate::note::decision_is_current(n.props.text("status"), n.props.get("superseded_by").is_some())
        {
            continue;
        }
        let title = one_line(&n.title(), 100);
        let summary = n.section("Decision").or_else(|| n.section("Fix")).unwrap_or_else(|| n.body.clone());
        if !terms.is_empty() {
            let text = format!("{title} {summary}").to_lowercase();
            if !terms.iter().all(|t| text.contains(t)) {
                continue;
            }
        }
        let origin = format!("{}:{} [{}]", source.name, g.id, g.path);
        let detail = if view == View::Brief { String::new() } else { format!(" · {}", one_line(&summary, 140)) };
        found.push(format!("bridge · {origin} → {} · {title}{detail}", p.name));
        if found.len() >= limit {
            break;
        }
    }
    Ok(found)
}
pub(in crate::cli) fn brief_lines(home: &Home, p: &Project, state: &State) -> Vec<String> {
    // Most projects have no incoming grant: one indexed local lookup, not
    // another database open or directory walk at every explicit project open.
    if !state
        .conn()
        .query_row("SELECT EXISTS(SELECT 1 FROM meta WHERE key GLOB 'local-bridge:v1:*')", [], |r| r.get::<_, bool>(0))
        .unwrap_or(false)
    {
        return Vec::new();
    }
    incoming(home, p, View::Brief, None, 2).unwrap_or_default()
}
pub(in crate::cli) fn find_bridges(cx: &Context, query: &str) -> Result<()> {
    ensure!(query.split_whitespace().next().is_some(), "enter a bridge search");
    let mut budget = Budget::new(cx.budget);
    let rows = incoming(&cx.home, cx.need_project()?, View::Find, Some(query), 12)?;
    for row in &rows {
        if !budget.add(row) {
            break;
        }
    }
    if rows.is_empty() {
        budget.add("No current, permitted bridge matches this query.");
    }
    print!("{}", budget.out);
    Ok(())
}
