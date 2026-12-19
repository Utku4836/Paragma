//! Bounded one-hop graph. An explicit edge lives only on its origin note;
//! inbound links are a derived view. Suggestions are never persisted.
use super::bridges::{self, View};
use crate::{
    cli::Context,
    index::{Index, update_note_checked},
    note::{Note, Value},
    output::Budget,
    project::{Project, plan},
    remote::local::stable_project_indexed,
};
use anyhow::{Context as _, Result, ensure};

const EDGES: &str = "graph_edges";
const CAP: usize = 24;
#[derive(Clone, Copy, clap::ValueEnum)]
pub(super) enum Relation {
    Supports,
    DependsOn,
    RelatesTo,
    Follows,
}
impl Relation {
    fn label(self) -> &'static str {
        match self {
            Self::Supports => "supports",
            Self::DependsOn => "depends-on",
            Self::RelatesTo => "relates-to",
            Self::Follows => "follows",
        }
    }
}
fn parse_edge(raw: &str) -> Option<(&str, &str)> {
    let (rel, id) = raw.split_once(':')?;
    (matches!(rel, "supports" | "depends-on" | "relates-to" | "follows") && local_id(id)).then_some((rel, id))
}
fn local_id(id: &str) -> bool {
    let b = id.as_bytes();
    (2..=20).contains(&b.len())
        && matches!(b[0], b'n' | b'd' | b'e' | b'p' | b'r')
        && b[1] != b'0'
        && b[1..].iter().all(u8::is_ascii_digit)
}
fn visible_record(ix: &Index, id: &str) -> Result<bool> {
    if !local_id(id) {
        return Ok(false);
    }
    let Some(r) = ix.note_by_ref(id)? else { return Ok(false) };
    Ok(!ix.is_markdown_attachment(&r.path)?)
}
pub(super) fn run(cx: &Context, p: &Project, id: &str, a: &super::Args) -> Result<()> {
    let (target, relation, remove, suggestions, records_only) =
        (a.to.as_deref(), a.relation, a.unlink, a.suggestions, a.records_only);
    if id == "bridges" {
        ensure!(target.is_none() && !suggestions, "bridge inspection has no edge or suggestion options");
        let rows = bridges::incoming(&cx.home, p, View::Graph, None, 12)?;
        let mut b = Budget::new(cx.budget);
        if rows.is_empty() {
            b.add("No current records are shared into this project for the graph.");
        }
        for line in rows {
            if !b.add(&line) {
                break;
            }
        }
        print!("{}", b.out);
        return Ok(());
    }
    if id.starts_with("file:") {
        ensure!(!records_only, "file views require separate file access");
        ensure!(target.is_none() && !suggestions, "inspect a managed file; create other edges on its owner note");
        let asset = crate::project::assets::resolve(p, id)?;
        println!("Graph · {}:{} [{}] · recorded parent: {} —includes→ {}", p.name, id, asset.rel, asset.owner, id);
        return Ok(());
    }
    // A numbered step keeps its slot even when dropped. Link it to records
    // only for literal [[record ID]] references; topic overlap is not proof.
    let ix = Index::open(p)?;
    let plan_read = stable_project_indexed(p, plan::FILE, &ix);
    let plan = if id.starts_with("step:") { plan_read? } else { plan_read.ok().flatten() }
        .map(|raw| plan::steps(&Note::parse(&raw)))
        .unwrap_or_default();
    if let Some(number) = id.strip_prefix("step:") {
        ensure!(target.is_none() && !suggestions, "inspect a plan step, or put [[ID]] links in its text");
        let i: usize = number.parse().context("expected a positive plan step number")?;
        let step = i.checked_sub(1).and_then(|i| plan.get(i)).context("unknown step number")?;
        ensure!(!step.dropped && number == i.to_string(), "step unavailable");
        let mut b = Budget::new(cx.budget);
        b.add(&format!("Graph · {}:{id} [project.md#Steps] · {}", p.name, crate::output::one_line(&step.text, 100)));
        for to in crate::search::graph::wiki_links(&step.text).into_iter().filter(|t| local_id(t)).take(8) {
            if records_only && !visible_record(&ix, &to)? {
                continue;
            }
            let status = if ix.note_by_ref(&to)?.is_some() { "recorded" } else { "unresolved" };
            b.add(&format!("{status}: {id} —mentions→ {to} [project.md#Steps:{i}]"));
        }
        print!("{}", b.out);
        return Ok(());
    }
    ensure!(local_id(id), "select a local project record ID");
    let row = ix.note_by_ref(id)?.context("unknown local project record")?;
    let raw = stable_project_indexed(p, &row.path, &ix)?.context("local source no longer available")?;
    let n = Note::parse(&raw);
    if let (Some(target), Some(relation)) = (target, relation) {
        ensure!(row.id == id && n.id() == Some(id), "record an edge on a whole note, not a single rule line");
        ensure!(local_id(target) && target != id, "choose a distinct local target ID");
        let to = ix.note_by_ref(target)?;
        ensure!(remove || to.is_some(), "target not found in this project");
        let mut edges = n.props.list(EDGES);
        let edge = format!("{}:{target}", relation.label());
        // Already in the requested state: do not touch the note's bytes or
        // local revision on repeat commands.
        if edges.contains(&edge) != remove {
            println!(
                "{} · {id} —{}→ {target} (already {})",
                p.name,
                relation.label(),
                if remove { "absent" } else { "recorded" }
            );
            return Ok(());
        }
        if remove {
            edges.retain(|e| *e != edge);
        } else {
            ensure!(edges.len() < CAP, "record has reached its explicit edge limit");
            edges.push(edge);
        }
        update_note_checked(p, &row.path, Some(&raw), |note, _, index| {
            ensure!(remove || index.note_by_ref(target)?.is_some(), "target no longer exists");
            if edges.is_empty() {
                note.props.remove(EDGES);
            } else {
                note.props.set(EDGES, Value::List(edges));
            }
            Ok(())
        })?;
        println!("{} · {id} —{}→ {target} ({})", p.name, relation.label(), if remove { "removed" } else { "recorded" });
        return Ok(());
    }
    let mut b = Budget::new(cx.budget);
    let kind = if crate::project::skills::is_skill(p, &row.path) { "project skill" } else { n.kind().as_str() };
    b.add(&format!("Graph · {}:{id} [{}] · {kind}, one hop", p.name, row.path));
    for (i, _) in plan
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.dropped && crate::search::graph::wiki_links(&s.text).iter().any(|t| t == id))
        .take(8)
    {
        b.add(&format!("backlink: step:{} —mentions→ {id} [project.md#Steps:{}]", i + 1, i + 1));
    }
    if row.id == id {
        for raw in n.props.list(EDGES).iter().take(CAP) {
            let Some((rel, to)) = parse_edge(raw) else { continue };
            if records_only && !visible_record(&ix, to)? {
                continue;
            }
            let status = if ix.note_by_ref(to)?.is_some() { "recorded" } else { "unresolved" };
            b.add(&format!("{status}: {id} —{rel}→ {to} [{}:graph_edges]", row.path));
        }
        for attachment in crate::project::attach::cards(&n).into_iter().take(if records_only { 0 } else { 8 }) {
            if let Some(asset) = crate::project::assets::from_card(id, &row.path, &attachment) {
                b.add(&format!(
                    "recorded: {id} —includes→ {} ({}) [{}#Attachments]",
                    asset.reference, asset.rel, row.path
                ));
            }
        }
    }
    // No full body/vector scan for explicit backlinks.
    let mut st =
        ix.db.prepare("SELECT id,path,props FROM notes WHERE instr(props,'\"graph_edges\"')>0 ORDER BY path")?;
    let rows =
        st.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    let mut incoming = 0;
    for record in rows {
        let (Some(source), path, props) = record? else { continue };
        if !local_id(&source) || (records_only && ix.is_markdown_attachment(&path)?) {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(&props).unwrap_or_default();
        if let Some(edges) = v[EDGES].as_array() {
            for (rel, to) in edges.iter().take(CAP).filter_map(|v| v.as_str().and_then(parse_edge)) {
                if to == id {
                    b.add(&format!("backlink: {source} —{rel}→ {id} [{path}:graph_edges]"));
                    incoming += 1;
                    if incoming >= 8 {
                        break;
                    }
                }
            }
        }
        if incoming >= 8 {
            break;
        }
    }
    for link in crate::search::graph::connected_by(p, &ix, id, 8, &[], suggestions)? {
        if records_only && (!visible_record(&ix, &link.id)? || link.why.contains("same code (")) {
            continue;
        }
        let source = match link.why.as_str() {
            "about the same" => "suggested · semantic similarity, not a recorded edge",
            "written in the same work" => "observed · local activity",
            "links here" | "linked from this" => "observed · source wikilink",
            _ => "derived · project record metadata",
        };
        b.add(&format!("{source}: {id} · {} · {}", link.id, link.why));
    }
    print!("{}", b.out);
    Ok(())
}
