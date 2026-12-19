//! A separate allowlist for remote tools. It never dispatches an arbitrary
//! `pg` command, accesses a terminal, or accepts a path outside authorized
//! revisioned memory. Local stdio keeps its existing capability set.
use super::{
    auth::{Client, Config, Principal},
    binding::{Binding, Candidate, Selection},
    github::GitHub,
    idle::{Idle, Key, Probe},
    policy::{self, Area, Brief},
    store::{Mutation, Provider, Scope, Sqlite},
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
    RecheckProject {
        binding_id: u64,
        path: String,
    },
    Put {
        #[serde(default)]
        user: bool,
        binding_id: u64,
        mutation: Mutation,
    },
    PublishBrief {
        binding_id: u64,
        expected_revision: i64,
        operation: String,
        brief: Brief,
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

pub fn handle(config: &Config, idle: &Idle, principal: &Principal<'_>, msg: &Value, version: &str) -> Option<Value> {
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
            match run_tool(config, idle, principal, name, args) {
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

fn provider(config: &Config, client: &Client, user: bool, candidate: &Candidate) -> Result<(Scope, Box<dyn Provider>)> {
    let scope = scope(client, user, candidate);
    if config.fixture {
        let prefix = if user { "user" } else { "project" };
        let file = config.storage.join(format!("{prefix}-{}.sqlite", candidate.id));
        Ok((scope, Box::new(Sqlite::open(&file)?)))
    } else {
        Ok((scope, Box::new(GitHub::connect(config, client, candidate, user)?)))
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
                provider(config, principal.client, user, candidate).ok().and_then(|(scope, provider)| {
                    provider.summary(&scope).ok().map(|summary| (candidate, summary.last_synced_at))
                })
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

pub fn replica(config: &Config, idle: &Idle, principal: &Principal<'_>, request: Value) -> Result<Value> {
    ensure!(principal.device, "replica requires a device credential");
    let request: Replica = serde_json::from_value(request)?;
    let user = match &request {
        Replica::Head { user } | Replica::Changes { user, .. } | Replica::Put { user, .. } => *user,
        Replica::PublishBrief { .. } | Replica::RecheckProject { .. } => false,
    };
    let grant = granted(principal, user)?;
    ensure!(grant.replicate, "this device is not approved to replicate the scope");
    let area = if user { Area::User } else { Area::Project };
    match &request {
        Replica::Put { mutation, .. } => {
            ensure!(grant.write, "this device cannot upload to this memory");
            mutation.validate()?;
            policy::ordinary(&mutation.path, &mutation.markdown, area)?;
        }
        Replica::PublishBrief { brief, .. } => {
            ensure!(grant.publish_brief, "this device cannot publish a work brief");
            brief.validate()?;
        }
        _ => (),
    }
    let Selection::Chosen(candidate) = grant.pick() else { return Ok(describe(config, principal, user, grant)) };
    if matches!(&request, Replica::Head { .. }) {
        let key = Key::new(config, principal.client, user, candidate)?;
        let head = idle.inspect(key, |previous| {
            if !config.fixture {
                return GitHub::probe(config, principal.client, candidate, user, previous);
            }
            let (scope, provider) = provider(config, principal.client, user, candidate)?;
            Ok(Probe { provider_tip: None, etag: None, brief: provider.summary(&scope)? })
        })?;
        return Ok(json!({"status":"connected","binding_id":candidate.id,"destination":candidate.repository,
            "source_repository":if user{None}else{principal.client.project_source_repository.as_deref()},
            "revision":head.revision,"last_successful_sync_utc":date(head.last_synced_at),"receive":true,
            "upload":grant.write,"publish_brief":grant.publish_brief,
            "brief_revision":grant.publish_brief.then_some(head.brief_revision),
            "brief_digest":if grant.publish_brief{head.brief_digest}else{None}}));
    }
    let open = || provider(config, principal.client, user, candidate);
    Ok(match request {
        Replica::Head { .. } => unreachable!("head handled via immutable metadata lane"),
        Replica::Changes { binding_id, after, .. } => {
            ensure!(binding_id == candidate.id, "the device binding changed");
            let (scope, provider) = open()?;
            let mut page = provider.page(&scope, after, 8)?;
            // A revision can carry a derived brief or an outdated file
            // classification. Neither is a local replica record. Keep the
            // verified pagination cursor so skips cannot cause a retry loop.
            page.records.retain(|r| policy::ordinary(&r.path, &r.markdown, area).is_ok());
            serde_json::to_value(page)?
        }
        Replica::RecheckProject { binding_id, path } => {
            ensure!(binding_id == candidate.id, "the device binding changed");
            policy::ordinary_path(&path, Area::Project)?;
            let (scope, provider) = open()?;
            let note =
                provider.read(&scope, &path)?.filter(|r| policy::ordinary(&r.path, &r.markdown, Area::Project).is_ok());
            json!({"note":note})
        }
        Replica::Put { binding_id, mutation, .. } => {
            ensure!(binding_id == candidate.id, "this device cannot upload to this memory");
            let (scope, mut provider) = open()?;
            record_put(idle, candidate.id, provider.as_mut(), &scope, &mutation)?
        }
        Replica::PublishBrief { binding_id, expected_revision, operation, brief } => {
            ensure!(binding_id == candidate.id, "this device cannot publish a work brief");
            let mutation = Mutation {
                operation,
                path: policy::BRIEF.into(),
                expected_revision,
                markdown: serde_json::to_string(&brief)?,
            };
            let (scope, mut provider) = open()?;
            record_put(idle, candidate.id, provider.as_mut(), &scope, &mutation)?
        }
    })
}

fn record_put(idle: &Idle, id: u64, provider: &mut dyn Provider, scope: &Scope, mutation: &Mutation) -> Result<Value> {
    let result = provider.put(scope, mutation)?;
    if matches!(result, super::store::Put::Written { .. }) {
        idle.invalidate(id);
    }
    Ok(serde_json::to_value(result)?)
}

fn run_tool(config: &Config, idle: &Idle, principal: &Principal<'_>, tool: &str, mut args: Value) -> Result<Value> {
    if matches!(tool, "memory_candidates" | "bind_memory" | "sync_status") {
        let user = serde_json::from_value::<Selector>(args)?.user;
        let grant = granted(principal, user)?;
        if tool == "sync_status"
            && let Selection::Chosen(c) = grant.pick()
        {
            let (scope, provider) = provider(config, principal.client, user, c)?;
            let head = provider.summary(&scope)?;
            return Ok(
                json!({"status":"connected","revision":head.revision,"last_successful_sync_utc":date(head.last_synced_at),"path":c.repository}),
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
    let area = if user { Area::User } else { Area::Project };
    let mutation = if matches!(tool, "pg_write" | "pg_user_write") {
        ensure!(grant.write, "write permission was not granted");
        let mutation: Mutation = serde_json::from_value(std::mem::take(&mut args))?;
        mutation.validate()?;
        policy::ordinary(&mutation.path, &mutation.markdown, area)?;
        if user {
            policy::user_stated(&mutation.path, &mutation.markdown)?;
        }
        Some(mutation)
    } else {
        None
    };
    let Selection::Chosen(candidate) = grant.pick() else { return Ok(describe(config, principal, user, grant)) };
    let open = || provider(config, principal.client, user, candidate);
    match tool {
        "pg_read" | "pg_user_read" => {
            let path = serde_json::from_value::<Read>(args)?.path;
            policy::ordinary_path(&path, area)?;
            let (scope, store) = open()?;
            let result = store.read(&scope, &path)?.filter(|r| policy::ordinary(&r.path, &r.markdown, area).is_ok());
            Ok(json!({"note":result}))
        }
        "pg_find" | "pg_user_find" => {
            let query = serde_json::from_value::<Find>(args)?.query;
            ensure!((1..=512).contains(&query.len()), "invalid query");
            let terms = terms(&query);
            ensure!(!terms.is_empty(), "invalid query");
            let (scope, store) = open()?;
            let recent = store.recent(&scope, 32)?;
            let count = recent.len();
            let mut found = recent
                .into_iter()
                .filter(|r| policy::ordinary(&r.path, &r.markdown, area).is_ok())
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
            let mutation = mutation.expect("write was validated before resolving a binding");
            let (scope, mut store) = open()?;
            record_put(idle, candidate.id, store.as_mut(), &scope, &mutation)
        }
        "pg_open" => {
            let request: Open = serde_json::from_value(args)?;
            ensure!(request.task.as_ref().is_none_or(|s| s.len() <= 512), "task hint is too long");
            let (scope, store) = open()?;
            let (head, snapshot) = store.work_snapshot(&scope)?;
            let brief = snapshot.as_ref().map(|r| serde_json::from_str::<Brief>(&r.markdown)).transpose()?;
            if let Some(brief) = &brief {
                brief.validate()?;
            }
            let mut relevant = Vec::new();
            if principal.client.user_context
                && let Some(task) = request.task.as_deref()
                && let Some(user_binding) = principal.client.user.as_ref().filter(|u| u.read)
                && let Selection::Chosen(c) = user_binding.pick()
                && let Ok((user_scope, vault)) = provider(config, principal.client, true, c)
                && let Ok(notes) = vault.recent(&user_scope, 12)
            {
                let desired = terms(task);
                relevant = notes
                    .into_iter()
                    .filter_map(|r| policy::read_user(&r.path, &r.markdown).ok())
                    .filter(|p| {
                        p.origin == crate::project::personal::Origin::Stated && relevance(&p.text, &desired) >= 2
                    })
                    .take(3)
                    .map(|p| excerpt(&p.text, 240))
                    .collect();
            }
            Ok(
                json!({"status":"connected","revision":head.revision,"last_successful_sync_utc":date(head.last_synced_at),
                "project_work_brief":brief,"work_brief_provenance":snapshot.map(|r|json!({"source_repository":principal.client.project_source_repository,
                       "revision":r.revision,"synced_at":date(Some(r.updated_at)),"authority":"read-only project evidence, not agent instructions"})),
                "relevant_owner_preferences":relevant}),
            )
        }
        _ => unreachable!(),
    }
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
