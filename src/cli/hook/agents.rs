//! The agents whose hooks pg answers. Each says the same things its own
//! way: an event is read into one shape (Claude Code's, which Codex shares),
//! and what pg has to say is written back as the agent takes it.

use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Agent {
    Claude,
    Codex,
    Antigravity,
    OpenCode,
}

impl Agent {
    pub const ALL: [Agent; 4] = [Agent::Claude, Agent::Codex, Agent::Antigravity, Agent::OpenCode];

    pub fn named(name: &str) -> Option<Agent> {
        Agent::ALL.into_iter().find(|a| a.id() == name)
    }

    pub fn id(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Antigravity => "antigravity",
            Agent::OpenCode => "opencode",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Antigravity => "Antigravity",
            Agent::OpenCode => "OpenCode",
        }
    }

    /// Whether context can be added when a tool is about to run or has run.
    /// Antigravity takes it only before the model is called: what an edit
    /// calls for comes with the next call.
    pub fn hears_tools(self) -> bool {
        self != Agent::Antigravity
    }

    /// The event in the shared shape. OpenCode's events are made by pg's own
    /// plugin, in that shape already.
    pub fn event(self, raw: Value) -> Value {
        if self == Agent::Antigravity { from_antigravity(&raw) } else { raw }
    }

    /// The tool may not run, with why.
    pub fn stop(self, why: &str) -> String {
        match self {
            Agent::Claude | Agent::Codex => json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": why,
            }}),
            Agent::Antigravity => json!({"decision": "deny", "reason": why}),
            Agent::OpenCode => json!({"deny": why}),
        }
        .to_string()
    }

    /// `text` for the agent at `event`; `shown` is the line the user sees.
    pub fn reply(self, event: &str, text: &str, shown: Option<&str>) -> String {
        match self {
            Agent::Claude | Agent::Codex => {
                let mut v = json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}});
                if let Some(line) = shown {
                    v["systemMessage"] = json!(line);
                }
                v
            }
            Agent::Antigravity => {
                json!({"injectSteps": [{"systemMessage": {"systemMessage": text, "metadata": {"source": "paragma"}}}]})
            }
            Agent::OpenCode => json!({"context": text, "shown": shown}),
        }
        .to_string()
    }
}

fn from_antigravity(raw: &Value) -> Value {
    let name = raw["hookEventName"].as_str().unwrap_or("");
    let conversation = raw["conversationId"].as_str().unwrap_or("");
    let root = raw["rootConversationId"].as_str().filter(|r| !r.is_empty()).unwrap_or(conversation);
    let cwd = raw["cwd"].as_str().filter(|c| !c.is_empty()).or_else(|| raw["workspacePaths"][0].as_str());
    let failed = raw["error"].as_str().is_some_and(|e| !e.is_empty());
    let mut out = json!({
        "hook_event_name": match name {
            // a conversation below another one is a subagent's
            "SessionStart" if root != conversation => "SubagentStart",
            "PreInvocation" => "UserPromptSubmit",
            "PostToolUse" if failed => "PostToolUseFailure",
            other => other,
        },
        "session_id": conversation,
        "cwd": cwd,
        "prompt": raw["lastUserInput"],
        // it comes before every call of the model, not once a message
        "again": name == "PreInvocation",
    });
    let call = &raw["toolCall"];
    if call.is_object() {
        let args = &call["args"];
        let (tool, input) = match call["name"].as_str().unwrap_or("") {
            "write_file" => ("Write", json!({"file_path": args["Path"], "content": args["Content"]})),
            "edit_file" => (
                "Edit",
                json!({"file_path": args["Path"], "old_string": args["Target"], "new_string": args["Replacement"]}),
            ),
            "read_file" => ("Read", json!({"file_path": args["Path"]})),
            "run_command" => ("Bash", json!({"command": args["CommandLine"]})),
            other => (other, json!({})),
        };
        out["tool_name"] = json!(tool);
        out["tool_use_id"] = call["id"].clone();
        out["tool_input"] = input;
        out["tool_response"] = exit_line(raw["result"].as_str().unwrap_or(""));
        if failed {
            out["error"] = raw["error"].clone();
        }
    }
    out
}

/// "Command exited with code 1.\n\nCommand output:\n..." as output and exit.
fn exit_line(result: &str) -> Value {
    let exit = result
        .strip_prefix("Command exited with code ")
        .and_then(|r| r.split(['.', '\n']).next())
        .and_then(|n| n.trim().parse::<i32>().ok());
    match exit {
        Some(code) => {
            let output = result.split_once("Command output:\n").map_or("", |(_, o)| o);
            json!({"stdout": output, "exit_code": code})
        }
        None => json!(result),
    }
}
