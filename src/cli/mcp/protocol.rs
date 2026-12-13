//! MCP protocol details kept out of the CLI argument mapping.
use super::{Context, error, ok};
use crate::project::{Project, skills};
use serde_json::{Value, json};

pub(super) const CURRENT: &str = "2026-07-28";
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
pub(super) const ICON: &str = "https://raw.githubusercontent.com/Utku4836/Paragma/main/.github/assets/icon.png";

pub(super) fn info() -> Value {
    json!({"name":"paragma","title":"Paragma","version":env!("CARGO_PKG_VERSION"),
        "description":"Local project memory for coding agents",
        "icons":[{"src":ICON,"mimeType":"image/png"}]})
}

pub(super) fn capabilities() -> Value {
    json!({"tools":{},"prompts":{}})
}

pub(super) fn modern(msg: &Value) -> bool {
    msg["method"] == "server/discover" || msg["params"]["_meta"][VERSION_KEY].is_string()
}

pub(super) fn version_error(msg: &Value) -> Option<Value> {
    let requested = msg["params"]["_meta"][VERSION_KEY].as_str()?;
    if requested == CURRENT {
        return None;
    }
    let mut e = error(msg.get("id")?.clone(), -32022, "Unsupported protocol version");
    e["error"]["data"] = json!({"requested":requested,"supported":[CURRENT]});
    Some(e)
}

pub(super) fn format(mut reply: Value, method: &str, modern: bool, legacy: bool) -> Value {
    let Some(result) = reply.get_mut("result") else { return reply };
    if modern {
        result["resultType"] = json!("complete");
        if matches!(method, "server/discover" | "tools/list" | "prompts/list") {
            result["ttlMs"] = json!(0);
            result["cacheScope"] = json!("private");
        }
    } else if legacy {
        if let Some(obj) = result.as_object_mut() {
            obj.remove("structuredContent");
        }
        for tool in result.get_mut("tools").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(obj) = tool.as_object_mut() {
                obj.remove("outputSchema");
            }
        }
    }
    reply
}

// A skill is selected only from a fresh listing for this project. No path
// received over the wire is ever used to open a file.
fn name(skill: &skills::Skill) -> String {
    let short = skill.path.rsplit('/').next().unwrap_or("skill");
    let label: String = short.chars().take(40).map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    format!("{label}-{}", crate::project::attach::hash(skill.path.as_bytes()))
}

fn available(project: &Project) -> Vec<skills::Skill> {
    if crate::project::check_name(&project.name).is_err() {
        return Vec::new();
    }
    skills::local(project)
}

pub(super) fn prompts(cx: &Context, id: Value, msg: &Value) -> Value {
    let all = cx.project.as_ref().map(available).unwrap_or_default();
    if msg["method"] == "prompts/list" {
        let prompts: Vec<_> =
            all.iter().map(|s| json!({"name":name(s),"title":s.path,"description":s.about})).collect();
        return ok(id, json!({"prompts":prompts}));
    }
    let Some(skill) = all.iter().find(|s| msg["params"]["name"] == name(s)) else {
        return error(id, -32602, "No such skill in this project");
    };
    let Some(p) = cx.project.as_ref() else { return error(id, -32602, "No project selected") };
    let path = p.note_file(&skill.path);
    if !path.canonicalize().is_ok_and(|file| p.dir.canonicalize().is_ok_and(|root| file.starts_with(root))) {
        return error(id, -32602, "Skill is outside this project");
    }
    let Ok(text) = crate::project::files::read_text(&path) else {
        return error(id, -32602, "Skill no longer available");
    };
    ok(id, json!({"description":skill.about,"messages":[{"role":"user","content":{"type":"text","text":text}}]}))
}

pub(super) fn listed_tools(cx: &Context) -> Value {
    use crate::decide::settings::{Mode, Settings};
    let mut tools = super::tools();
    // With autonomous jobs enabled, a lookup can trigger a change to a
    // note. Only advertise read-only lookups when that feature is off.
    if Settings::load(&cx.home).mode == Mode::Off {
        for tool in tools.as_array_mut().into_iter().flatten() {
            if matches!(tool["name"].as_str(), Some("pg_read" | "pg_ls" | "pg_find")) {
                tool["annotations"] = json!({"readOnlyHint":true});
            }
        }
    }
    tools
}
