//! A separate allowlist for remote tools. It never dispatches an arbitrary
//! `pg` command, accesses a terminal, or accepts a path outside authorized
//! revisioned memory. Local stdio keeps its existing capability set.
use super::{
    auth::{Client, Config, Principal},
    binding::{Binding, Candidate, Selection},
    github::GitHub,
    store::{Mutation, Provider, Scope, Sqlite, path_key},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const CURRENT: &str = "2026-07-28";
pub const LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Open {
    task: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Find {
    query: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selector {
    #[serde(default)]
    user: bool,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Replica {
    Head {
        #[serde(default)]
        user: bool,
    },
    Changes {
        #[serde(default)]
        user: bool,
        binding_id: u64,
        after: i64,
    },
    Put {
        #[serde(default)]
        user: bool,
        binding_id: u64,
        mutation: Mutation,
    },
}

pub fn error(id: Value, code: i64, message: &'static str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
fn result(id: Value, data: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":data})
}

fn schema(description: &str, name: &str, properties: Value, required: &[&str], read_only: bool) -> Value {
    json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
        "annotations":{"readOnlyHint":read_only,"destructiveHint":false,"openWorldHint":false}})
}

fn tool_list(principal: &Principal<'_>) -> Vec<Value> {
    let text = json!({"type":"string"});
    let select = json!({"user":{"type":"boolean","description":"Use the independent owner-only scope"}});
    let query = json!({"query":text});
    let read = json!({"path":text});
    let write =
        json!({"path":text,"operation":text,"expected_revision":{"type":"integer","minimum":0},"markdown":text});
    let mut out = vec![
        schema(
            "List authorized memory destinations without opening their contents.",
            "memory_candidates",
            select.clone(),
            &[],
            true,
        ),
        schema(
            "Get the owner setup step when a binding is ambiguous or absent. This tool cannot make the owner's choice.",
            "bind_memory",
            select.clone(),
            &[],
            true,
        ),
        schema("Read the authorized memory binding and scoped sync revision.", "sync_status", select, &[], true),
    ];
    if let Some(project) = principal.client.project.as_ref().filter(|p| p.read) {
        out.extend([
            schema("Read the connected project's synced continuity. A brief task hint can match owner preferences when separately permitted.", "pg_open", json!({"task":text}), &[], true),
            schema("Look up text in the current project's synced notes.", "pg_find", query.clone(), &["query"], true),
            schema("Read a note by its scoped relative Markdown name.", "pg_read", read.clone(), &["path"], true),
        ]);
        if project.write {
            out.push(schema(
                "Create or update a project note with an explicit revision and stable retry identifier.",
                "pg_write",
                write.clone(),
                &["path", "operation", "expected_revision", "markdown"],
                false,
            ));
        }
    }
    if let Some(user) = principal.client.user.as_ref().filter(|p| p.read) {
        out.extend([
            schema("Look up a preference in the separate User scope.", "pg_user_find", query, &["query"], true),
            schema("Read a scoped User preference by its note identifier.", "pg_user_read", read, &["path"], true),
        ]);
        if user.write {
            out.push(schema(
                "Save a user-stated preference, using the same revision and retry discipline as project write.",
                "pg_user_write",
                write,
                &["path", "operation", "expected_revision", "markdown"],
                false,
            ));
        }
    }
    out
}

pub fn handle(config: &Config, principal: &Principal<'_>, msg: &Value, version: &str) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg["method"].as_str().unwrap_or_default();
    let modern = version == CURRENT;
    let info = json!({"name":"paragma","title":"Paragma","version":env!("CARGO_PKG_VERSION"),"description":"Scoped project and owner memory"});
    let caps = json!({"tools":{}});
    let how = "Only configured scopes are available. Use pg_open to get current project continuity, not to search other stored projects. Use explicit User tools only if independently authorized. Writes require an operation identifier and the revision last read. Resolve an ambiguous binding through the owner's setup action.";
    let mut response = match method {
        "server/discover" if modern => result(
            id,
            json!({"supportedVersions":[CURRENT],"capabilities":caps,
            "_meta":{"io.modelcontextprotocol/serverInfo":info}, "instructions":how}),
        ),
        "initialize" if !modern => {
            result(id, json!({"protocolVersion":version,"serverInfo":info,"capabilities":caps,"instructions":how}))
        }
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({"tools":tool_list(principal)})),
        "tools/call" => {
            let Some(name) = msg["params"]["name"].as_str() else {
                return Some(error(id, -32602, "Tool name required"));
            };
            let args = msg["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
            match run_tool(config, principal, name, args) {
                Ok(out) => result(
                    id,
                    json!({"content":[{"type":"text","text":out.to_string()}],"structuredContent":out,"isError":false}),
                ),
                Err(_) => result(
                    id,
                    json!({"content":[{"type":"text","text":"Memory action unavailable. Verify selection, permission and input. No write is implied; retry the same operation ID after a lost acknowledgement."}],"isError":true}),
                ),
            }
        }
        _ => error(id, -32601, "Method not available in the remote memory service"),
    };
    if let Some(r) = response.get_mut("result") {
        if modern {
            r["resultType"] = json!("complete");
            if matches!(method, "tools/list" | "server/discover") {
                r["ttlMs"] = json!(0);
                r["cacheScope"] = json!("private");
            }
        } else if version == "2025-03-26" {
            r.as_object_mut().map(|obj| obj.remove("structuredContent"));
        }
    }
    Some(response)
}

fn granted<'a>(principal: &Principal<'a>, user: bool) -> Result<&'a Binding> {
    (if user { principal.client.user.as_ref() } else { principal.client.project.as_ref() })
        .filter(|binding| binding.read)
        .context("no access to this memory scope")
}

fn scope(client: &Client, user: bool, candidate: &Candidate) -> Scope {
    if user { Scope::User(client.github_owner_id) } else { Scope::Project(candidate.id) }
}

fn provider(
    config: &Config,
    client: &Client,
    user: bool,
    candidate: &Candidate,
) -> Result<(Scope, Box<dyn Provider>, Option<i64>)> {
    let scope = scope(client, user, candidate);
    if config.fixture {
        let prefix = if user { "user" } else { "project" };
        let file = config.storage.join(format!("{prefix}-{}.sqlite", candidate.id));
        let store = Sqlite::open(&file)?;
        let time = store.recent(&scope, 1)?.first().map(|r| r.updated_at);
        Ok((scope, Box::new(store), time))
    } else {
        let store = GitHub::connect(config, client, candidate, user)?;
        let time = store.last_sync()?;
        Ok((scope, Box::new(store), time))
    }
}

fn date(value: Option<i64>) -> Option<String> {
    let value = value.filter(|v| *v > 0)?;
    let t = value.rem_euclid(86_400);
    Some(format!("{}T{:02}:{:02}:{:02}Z", crate::output::date(value), t / 3600, t % 3600 / 60, t % 60))
}

fn describe(config: &Config, principal: &Principal<'_>, user: bool, binding: &Binding) -> Value {
    let list = |items: Vec<&Candidate>| {
        let found = items
            .into_iter()
            .filter_map(|candidate| {
                provider(config, principal.client, user, candidate).ok().map(|(_, _, time)| (candidate, time))
            })
            .collect::<Vec<_>>();
        let newest = found
            .iter()
            .filter_map(|(c, t)| t.map(|t| (c.id, t)))
            .max_by_key(|(_, t)| *t)
            .filter(|(_, t)| found.iter().filter(|(_, v)| *v == Some(*t)).count() == 1)
            .map(|(id, _)| id);
        let candidates = found.into_iter().map(|(c, t)| json!({"id":c.id,"alias":c.alias,"provider":"github","path":c.repository,
            "last_successful_sync_utc":date(t),"sync_time_status":if t.is_some(){"verified"}else{"unknown"},"recommended_by_recency":newest==Some(c.id)})).collect::<Vec<_>>();
        json!(candidates)
    };
    match binding.pick() {
        Selection::Empty => json!({"status":"unbound","setup_url":config.setup_url}),
        Selection::Ask(items) => {
            json!({"status":"choice_required","candidates":list(items),"setup_url":config.setup_url,
            "message":"Ask the owner to choose an authorized memory destination; recommendations never bind automatically."})
        }
        Selection::Chosen(c) => json!({"status":"selected","candidates":list(vec![c])}),
    }
}

pub fn replica(config: &Config, principal: &Principal<'_>, request: Value) -> Result<Value> {
    ensure!(principal.device, "replica requires a device credential");
    let request: Replica = serde_json::from_value(request)?;
    let user = match &request {
        Replica::Head { user } | Replica::Changes { user, .. } | Replica::Put { user, .. } => *user,
    };
    let grant = granted(principal, user)?;
    ensure!(grant.replicate, "this device is not approved to replicate the scope");
    let Selection::Chosen(candidate) = grant.pick() else { return Ok(describe(config, principal, user, grant)) };
    let (scope, mut provider, time) = provider(config, principal.client, user, candidate)?;
    Ok(match request {
        Replica::Head { .. } => {
            json!({"status":"connected","binding_id":candidate.id,"destination":candidate.repository,"source_repository":if user {None}else{principal.client.project_source_repository.as_deref()},"revision":provider.head(&scope)?,"last_successful_sync_utc":date(time)})
        }
        Replica::Changes { binding_id, after, .. } => {
            ensure!(binding_id == candidate.id, "the device binding changed");
            serde_json::to_value(provider.page(&scope, after, 8)?)?
        }
        Replica::Put { binding_id, mutation, .. } => {
            ensure!(grant.write && binding_id == candidate.id, "this device cannot upload to this memory");
            validate_write(&mutation, user, true)?;
            serde_json::to_value(provider.put(&scope, &mutation)?)?
        }
    })
}

fn run_tool(config: &Config, principal: &Principal<'_>, tool: &str, args: Value) -> Result<Value> {
    if matches!(tool, "memory_candidates" | "bind_memory" | "sync_status") {
        let user = serde_json::from_value::<Selector>(args)?.user;
        let grant = granted(principal, user)?;
        if tool == "sync_status"
            && let Selection::Chosen(c) = grant.pick()
        {
            let (scope, provider, time) = provider(config, principal.client, user, c)?;
            return Ok(
                json!({"status":"connected","revision":provider.head(&scope)?,"last_successful_sync_utc":date(time),"path":c.repository}),
            );
        }
        return Ok(describe(config, principal, user, grant));
    }
    let user = matches!(tool, "pg_user_read" | "pg_user_find" | "pg_user_write");
    ensure!(
        matches!(
            tool,
            "pg_open" | "pg_read" | "pg_find" | "pg_write" | "pg_user_read" | "pg_user_find" | "pg_user_write"
        ),
        "unknown tool"
    );
    let grant = granted(principal, user)?;
    let Selection::Chosen(candidate) = grant.pick() else { return Ok(describe(config, principal, user, grant)) };
    let (scope, mut store, time) = provider(config, principal.client, user, candidate)?;
    match tool {
        "pg_read" | "pg_user_read" => {
            let path = serde_json::from_value::<Read>(args)?.path;
            Ok(json!({"note":store.read(&scope, &path)?}))
        }
        "pg_find" | "pg_user_find" => {
            let query = serde_json::from_value::<Find>(args)?.query;
            ensure!((1..=512).contains(&query.len()), "invalid query");
            let terms = terms(&query);
            ensure!(!terms.is_empty(), "invalid query");
            let recent = store.recent(&scope, 32)?;
            let count = recent.len();
            let mut found = recent
                .into_iter()
                .filter_map(|r| {
                    let score = relevance(&format!("{}\n{}", r.path, r.markdown), &terms);
                    (score != 0).then_some((score, r))
                })
                .collect::<Vec<_>>();
            found.sort_by_key(|(n, r)| std::cmp::Reverse((*n, r.revision)));
            let found = found
                .into_iter()
                .take(8)
                .map(|(_, r)| json!({"path":r.path,"revision":r.revision,"excerpt":excerpt(&r.markdown, 360)}))
                .collect::<Vec<_>>();
            Ok(json!({"matches":found,"examined_recent_notes":count,"search":"recent synced text"}))
        }
        "pg_write" | "pg_user_write" => {
            ensure!(grant.write, "write permission was not granted");
            let mutation: Mutation = serde_json::from_value(args)?;
            validate_write(&mutation, user, false)?;
            Ok(serde_json::to_value(store.put(&scope, &mutation)?)?)
        }
        "pg_open" => {
            let request: Open = serde_json::from_value(args)?;
            ensure!(request.task.as_ref().is_none_or(|s| s.len() <= 512), "task hint is too long");
            let project =
                store.read(&scope, crate::project::plan::FILE)?.map(|r| crate::note::Note::parse(&r.markdown));
            let goal = project.as_ref().map(crate::project::plan::goal);
            let plan = project
                .as_ref()
                .map(crate::project::plan::steps)
                .unwrap_or_default()
                .into_iter()
                .filter(crate::project::plan::Step::open)
                .take(8)
                .map(|s| excerpt(&s.text, 360))
                .collect::<Vec<_>>();
            let instructions = store.read(&scope, crate::record::RULES_FILE)?.map(|r| excerpt(&r.markdown, 4_000));
            let current = store
                .recent(&scope, 12)?
                .into_iter()
                .filter(|r| {
                    let n = crate::note::Note::parse(&r.markdown);
                    n.kind() == crate::note::Kind::Decision
                        && crate::note::decision_is_current(
                            n.props.text("status"),
                            n.props.text("superseded_by").is_some(),
                        )
                })
                .take(3)
                .map(|r| json!({"path":r.path,"decision":excerpt(&r.markdown,460)}))
                .collect::<Vec<_>>();
            let mut relevant = Vec::new();
            if principal.client.user_context
                && let Some(task) = request.task.as_deref()
                && let Some(user_binding) = principal.client.user.as_ref().filter(|u| u.read)
                && let Selection::Chosen(c) = user_binding.pick()
                && let Ok((user_scope, vault, _)) = provider(config, principal.client, true, c)
                && let Ok(notes) = vault.recent(&user_scope, 12)
            {
                let desired = terms(task);
                relevant = notes
                    .into_iter()
                    .filter_map(|r| decode_user(&r.markdown).ok())
                    .filter(|p| {
                        p.origin == crate::project::personal::Origin::Stated && relevance(&p.text, &desired) >= 2
                    })
                    .take(3)
                    .map(|p| excerpt(&p.text, 240))
                    .collect();
            }
            Ok(json!({"status":"connected","revision":store.head(&scope)?,"last_successful_sync_utc":date(time),
                "project_goal":goal,"project_instructions":instructions,"next_work":plan,"current_decisions":current,"relevant_owner_preferences":relevant}))
        }
        _ => unreachable!(),
    }
}

pub fn decode_user(markdown: &str) -> Result<crate::project::personal::Preference> {
    let rest = markdown.strip_prefix("<!-- paragma:remote-user 1 -->\n").context("invalid owner note format")?;
    let p: crate::project::personal::Preference = serde_json::from_str(rest)?;
    let mut scope = crate::project::personal::Personal::default();
    scope.adopt_synced(p.clone())?;
    Ok(p)
}

pub fn encode_user(p: &crate::project::personal::Preference) -> Result<String> {
    Ok(format!("<!-- paragma:remote-user 1 -->\n{}", serde_json::to_string(p)?))
}

fn validate_write(write: &Mutation, user: bool, device: bool) -> Result<()> {
    write.validate()?;
    let key = path_key(&write.path)?;
    if user {
        let p = decode_user(&write.markdown)?;
        ensure!(format!("notes/p{}.md", p.id) == write.path, "owner note ID does not match its path");
        ensure!(
            device || p.origin == crate::project::personal::Origin::Stated,
            "remote writes require a user-stated preference"
        );
    } else {
        ensure!(
            device
                || !(matches!(key.as_str(), "project.md" | "rules.md" | "core.md" | "next.md")
                    || key.starts_with("skills/")),
            "only an approved replica can send protected project instructions, skills or work state"
        );
    }
    Ok(())
}

fn terms(s: &str) -> BTreeSet<String> {
    crate::project::personal::fold(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.chars().count() > 2)
        .take(16)
        .map(str::to_owned)
        .collect()
}
fn relevance(s: &str, terms: &BTreeSet<String>) -> usize {
    let s = crate::project::personal::fold(s);
    s.split(|c: char| !c.is_alphanumeric()).filter(|word| terms.contains(*word)).collect::<BTreeSet<_>>().len()
}
fn excerpt(s: &str, limit: usize) -> String {
    s.chars().take(limit).collect()
}
