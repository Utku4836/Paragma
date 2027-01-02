//! Paragma as an MCP server in the apps that start MCP servers: where each
//! keeps its servers, putting `pg mcp` there and taking it out. Always for
//! every conversation (the apps keep MCP servers globally). Every other
//! server and setting in those files stays as it is.
//!
//! | App            | Where                                              |
//! |----------------|----------------------------------------------------|
//! | Claude Code    | `claude mcp add --scope user`, else `~/.claude.json` |
//! | Claude Desktop | `claude_desktop_config.json` in its app folder     |
//! | Codex          | `codex mcp add`, else `~/.codex/config.toml`       |
//! | Antigravity    | `~/.gemini/config/mcp_config.json`                 |
//! | Cursor         | `~/.cursor/mcp.json`                               |

use super::hooks::Change;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The name Paragma's server has in every app.
pub const NAME: &str = "paragma";

/// An app that starts MCP servers.
pub struct Client {
    pub id: &'static str,
    pub name: &'static str,
    /// The files it keeps its servers in (the first is the one it reads;
    /// others are older places it may still read).
    pub files: Vec<PathBuf>,
    /// Its own command for adding servers, when found ("claude", "codex").
    pub cli: Option<PathBuf>,
    pub installed: bool,
}

fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

fn codex_home() -> PathBuf {
    super::codex_home()
}

/// Claude Code's .claude.json: next to its other files when `$CLAUDE_CONFIG_DIR`
/// is set (that is where `claude mcp add` writes it), else `~/.claude.json`.
fn claude_json() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(p) if !p.is_empty() => PathBuf::from(p).join(".claude.json"),
        _ => home().join(".claude.json"),
    }
}

/// Claude Desktop's folder: %APPDATA%\Claude, ~/Library/Application
/// Support/Claude, ~/.config/Claude.
fn desktop_dir() -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join("Claude")
    } else if cfg!(target_os = "macos") {
        home().join("Library").join("Application Support").join("Claude")
    } else {
        home().join(".config").join("Claude")
    }
}

/// Tests set PARAGMA_MCP_FILES to write the files even when the app's own
/// command is there.
fn use_cli() -> bool {
    std::env::var_os("PARAGMA_MCP_FILES").is_none()
}

/// Every app pg can add its server to, found here or not.
pub fn clients() -> Vec<Client> {
    let h = home();
    let claude_cli = super::which("claude").filter(|_| use_cli());
    let codex_cli = super::which("codex").filter(|_| use_cli());
    let gemini = h.join(".gemini");
    let mut antigravity = vec![gemini.join("config").join("mcp_config.json")];
    // an older place, still read by some versions
    let older = gemini.join("antigravity").join("mcp_config.json");
    if older.is_file() {
        antigravity.push(older);
    }
    vec![
        Client {
            id: "claude",
            name: "Claude Code",
            files: vec![claude_json()],
            installed: super::which("claude").is_some() || super::claude_home().is_dir(),
            cli: claude_cli,
        },
        Client {
            id: "claude-desktop",
            name: "Claude Desktop",
            files: vec![desktop_dir().join("claude_desktop_config.json")],
            installed: desktop_dir().is_dir(),
            cli: None,
        },
        Client {
            id: "codex",
            name: "Codex",
            files: vec![codex_home().join("config.toml")],
            installed: super::which("codex").is_some() || codex_home().is_dir(),
            cli: codex_cli,
        },
        Client {
            id: "antigravity",
            name: "Antigravity",
            installed: gemini.join("antigravity").is_dir()
                || gemini.join("config").is_dir()
                || gemini.join("antigravity-cli").is_dir()
                || super::which("agy").is_some(),
            files: antigravity,
            cli: None,
        },
        Client {
            id: "cursor",
            name: "Cursor",
            files: vec![h.join(".cursor").join("mcp.json")],
            installed: h.join(".cursor").is_dir(),
            cli: None,
        },
    ]
}

pub fn find(id: &str) -> Option<Client> {
    clients().into_iter().find(|c| c.id.eq_ignore_ascii_case(id) || c.name.eq_ignore_ascii_case(id))
}

/// The arguments the app starts pg with: it says which app it is, so pg
/// knows whether hooks already give that app the brief.
fn args(c: &Client) -> Vec<String> {
    vec!["mcp".into(), "--client".into(), c.id.into()]
}

/// Whether the app has Paragma's server.
pub fn installed(c: &Client) -> bool {
    let Some(file) = c.files.first() else { return false };
    if c.id == "codex" {
        return std::fs::read_to_string(file).is_ok_and(|t| toml_block(&t).is_some());
    }
    read_json(file).is_ok_and(|v| v["mcpServers"][NAME].is_object())
}

/// Whether the app's entry starts this pg as this version would write it
/// (an update may have put pg elsewhere, or changed its arguments).
pub fn runs(c: &Client, exe: &Path) -> bool {
    let Some(file) = c.files.first() else { return false };
    let same = |a: &str| {
        let norm = |s: &str| {
            let s = s.replace('\\', "/");
            if cfg!(windows) { s.to_lowercase() } else { s }
        };
        norm(a) == norm(&exe.to_string_lossy())
    };
    if c.id == "codex" {
        let Ok(text) = std::fs::read_to_string(file) else { return false };
        let Some((a, b)) = toml_block(&text) else { return false };
        let lines: Vec<&str> = text.lines().collect();
        let value = |key: &str| {
            lines[a..b].iter().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == key).then(|| v.trim().to_string())
            })
        };
        let args = format!("[{}]", args(c).iter().map(|a| toml_string(a)).collect::<Vec<_>>().join(", "));
        return value("command").is_some_and(|v| same(v.trim_matches('"'))) && value("args").as_deref() == Some(&args);
    }
    let Ok(v) = read_json(file) else { return false };
    let entry = &v["mcpServers"][NAME];
    let args: Vec<String> =
        entry["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect();
    entry["command"].as_str().is_some_and(same) && args == self::args(c)
}

/// The command line the app starts Paragma's server with.
pub fn command(c: &Client) -> Option<Vec<String>> {
    let file = c.files.first()?;
    if c.id == "codex" {
        let text = std::fs::read_to_string(file).ok()?;
        let (a, b) = toml_block(&text)?;
        let lines: Vec<&str> = text.lines().collect();
        let value = |key: &str| {
            lines[a..b].iter().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim()))
        };
        // a TOML string or list of strings as pg writes them reads as JSON;
        // a literal one ('C:\\pg.exe') is taken as it stands
        let program = value("command")?;
        let program = serde_json::from_str(program).unwrap_or_else(|_| program.trim_matches('\'').to_string());
        let args: Vec<String> = serde_json::from_str(value("args")?).ok()?;
        return Some(std::iter::once(program).chain(args).collect());
    }
    let v = read_json(file).ok()?;
    let entry = &v["mcpServers"][NAME];
    let args = entry["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string));
    Some(std::iter::once(entry["command"].as_str()?.to_string()).chain(args).collect())
}

/// Puts (or updates) Paragma's server in the app.
pub fn install(c: &Client, exe: &Path) -> Result<Change> {
    if let Some(cli) = &c.cli {
        // the app's own command: remove the old entry, add the new one
        let _ = run(cli, &remove_args(c));
        let mut a: Vec<String> = match c.id {
            "claude" => vec!["mcp".into(), "add".into(), "--scope".into(), "user".into(), NAME.into(), "--".into()],
            _ => vec!["mcp".into(), "add".into(), NAME.into(), "--".into()],
        };
        a.push(exe.to_string_lossy().into_owned());
        a.extend(args(c));
        run(cli, &a)?;
        return Ok(Change::Written);
    }
    let mut changed = Change::Unchanged;
    for file in &c.files {
        let done = if c.id == "codex" { toml_install(file, exe, &args(c))? } else { json_install(c, file, exe)? };
        if done == Change::Written {
            changed = Change::Written;
        }
    }
    Ok(changed)
}

/// Takes Paragma's server out of the app.
pub fn remove(c: &Client) -> Result<Change> {
    if let Some(cli) = &c.cli {
        if !installed(c) {
            return Ok(Change::Unchanged);
        }
        run(cli, &remove_args(c))?;
        return Ok(Change::Written);
    }
    let mut changed = Change::Unchanged;
    for file in c.files.iter().filter(|f| f.is_file()) {
        let done = if c.id == "codex" { toml_remove(file)? } else { json_remove(file)? };
        if done == Change::Written {
            changed = Change::Written;
        }
    }
    Ok(changed)
}

fn remove_args(c: &Client) -> Vec<String> {
    match c.id {
        "claude" => vec!["mcp".into(), "remove".into(), "--scope".into(), "user".into(), NAME.into()],
        _ => vec!["mcp".into(), "remove".into(), NAME.into()],
    }
}

fn run(cli: &Path, args: &[String]) -> Result<()> {
    let o = std::process::Command::new(cli)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| format!("run {}", cli.display()))?;
    if !o.status.success() {
        bail!(
            "{} {}: {}",
            cli.file_name().unwrap_or_default().to_string_lossy(),
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    Ok(())
}

fn read_json(path: &Path) -> Result<Value> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(json!({})),
        Ok(text) => {
            let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .with_context(|| format!("{} is not valid JSON; it was left as it is", path.display()))?;
            if !v.is_object() {
                bail!("{} is not a JSON object; it was left as it is", path.display());
            }
            Ok(v)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

fn write_json(path: &Path, before: &Value, after: &Value) -> Result<Change> {
    if before == after {
        return Ok(Change::Unchanged);
    }
    let text = super::layout::apply(&std::fs::read_to_string(path).unwrap_or_default(), before, after);
    crate::project::files::write_settings(path, text.as_bytes())?;
    Ok(Change::Written)
}

fn json_install(c: &Client, path: &Path, exe: &Path) -> Result<Change> {
    let before = read_json(path)?;
    let mut doc = before.clone();
    let root = doc.as_object_mut().expect("read gives an object");
    let servers = root.entry("mcpServers").or_insert_with(|| json!({}));
    let Some(servers) = servers.as_object_mut() else {
        bail!("{}: \"mcpServers\" is not an object; it was left as it is", path.display());
    };
    // what else the entry says (env, a timeout) is the user's
    let mut entry = servers.get(NAME).filter(|e| e.is_object()).cloned().unwrap_or_else(|| json!({}));
    entry["command"] = json!(exe.to_string_lossy());
    entry["args"] = json!(args(c));
    if c.id == "claude" {
        entry["type"] = json!("stdio");
        if !entry["env"].is_object() {
            entry["env"] = json!({});
        }
    }
    servers.insert(NAME.into(), entry);
    write_json(path, &before, &doc)
}

fn json_remove(path: &Path) -> Result<Change> {
    let before = read_json(path)?;
    let mut doc = before.clone();
    if let Some(s) = doc["mcpServers"].as_object_mut() {
        s.remove(NAME);
    }
    write_json(path, &before, &doc)
}

/// Where Paragma's table is in a config.toml: its first line and the line
/// after its last (its subtables, `[mcp_servers.paragma.env]`, with it).
fn toml_block(text: &str) -> Option<(usize, usize)> {
    let lines: Vec<&str> = text.lines().collect();
    let head = format!("[mcp_servers.{NAME}]");
    let sub = format!("[mcp_servers.{NAME}.");
    let start = lines.iter().position(|l| l.trim() == head)?;
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, l)| l.trim_start().starts_with('[') && !l.trim_start().starts_with(&sub))
        .map(|(i, _)| i)
        .unwrap_or(lines.len());
    // a comment right above the next table is that table's
    let own = |l: &str| !l.trim().is_empty() && !l.trim_start().starts_with('#');
    let end = lines[start..end].iter().rposition(|l| own(l)).map_or(start + 1, |i| start + i + 1);
    Some((start, end))
}

fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "/").replace('"', "\\\""))
}

fn toml_install(path: &Path, exe: &Path, args: &[String]) -> Result<Change> {
    let before = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let keys = [
        ("command", format!("command = {}", toml_string(&exe.to_string_lossy()))),
        ("args", format!("args = [{}]", args.iter().map(|a| toml_string(a)).collect::<Vec<_>>().join(", "))),
    ];
    let table = format!("[mcp_servers.{NAME}]\n{}\n{}\n", keys[0].1, keys[1].1);
    let lines: Vec<&str> = before.lines().collect();
    let mut out: Vec<String> = Vec::new();
    match toml_block(&before) {
        Some((a, b)) => {
            out.extend(lines[..a].iter().map(|l| l.to_string()));
            out.extend(table.lines().map(str::to_string));
            // what else the table says (env, a timeout) is the user's
            let mut in_list = false;
            let mut sub = false;
            for l in &lines[a + 1..b] {
                sub |= l.trim_start().starts_with('[') && !in_list;
                if in_list {
                    in_list = !l.trim_end().ends_with(']');
                    continue;
                }
                let key = l.split_once('=').map(|(k, _)| k.trim());
                if !sub && keys.iter().any(|(k, _)| key == Some(k)) {
                    let value = l.split_once('=').map_or("", |(_, v)| v.trim());
                    in_list = value.starts_with('[') && !value.contains(']');
                    continue;
                }
                out.push(l.to_string());
            }
            out.extend(lines[b..].iter().map(|l| l.to_string()));
        }
        None => {
            out.extend(lines.iter().map(|l| l.to_string()));
            while out.last().is_some_and(|l| l.trim().is_empty()) {
                out.pop();
            }
            if !out.is_empty() {
                out.push(String::new());
            }
            out.extend(table.lines().map(str::to_string));
        }
    }
    let after = out.join("\n") + "\n";
    if after == before {
        return Ok(Change::Unchanged);
    }
    crate::project::files::write_settings(path, after.as_bytes())?;
    Ok(Change::Written)
}

fn toml_remove(path: &Path) -> Result<Change> {
    let before = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let Some((a, b)) = toml_block(&before) else { return Ok(Change::Unchanged) };
    let lines: Vec<&str> = before.lines().collect();
    let mut out: Vec<&str> = lines[..a].to_vec();
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    let rest: Vec<&str> = lines[b..].iter().copied().skip_while(|l| l.trim().is_empty()).collect();
    if !rest.is_empty() {
        if !out.is_empty() {
            out.push("");
        }
        out.extend(rest);
    }
    let after = if out.is_empty() { String::new() } else { out.join("\n") + "\n" };
    crate::project::files::write_settings(path, after.as_bytes())?;
    Ok(Change::Written)
}

/// Whether Paragma's hooks already give this app's conversations the
/// brief (then the server does not say it again).
pub fn hooks_give_the_brief(client: &str, cwd: &Path) -> bool {
    if !super::hooks::AGENTS.contains(&client) {
        return false;
    }
    super::hooks::installed(&super::hooks::file(client, None))
        || cwd.ancestors().any(|d| super::hooks::installed(&super::hooks::file(client, Some(d))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_keeps_what_the_user_added_to_the_entry() -> Result<()> {
        let d = tempfile::tempdir()?;
        let args = ["mcp".to_string(), "--client".into(), "codex".into()];
        let toml = d.path().join("config.toml");
        let text = "model = \"m\"\n\n[mcp_servers.paragma]\ncommand = \"/old/pg\"\nargs = [\n  \"mcp\",\n]\nstartup_timeout_sec = 30\n\n[mcp_servers.paragma.env]\nPARAGMA_HOME = \"/m\"\n\n# about the next one\n[mcp_servers.other]\ncommand = \"x\"\n";
        std::fs::write(&toml, text)?;
        assert!(toml_install(&toml, Path::new("/new/pg"), &args)? == Change::Written);
        let wanted = "model = \"m\"\n\n[mcp_servers.paragma]\ncommand = \"/new/pg\"\nargs = [\"mcp\", \"--client\", \"codex\"]\nstartup_timeout_sec = 30\n\n[mcp_servers.paragma.env]\nPARAGMA_HOME = \"/m\"\n\n# about the next one\n[mcp_servers.other]\ncommand = \"x\"\n";
        assert_eq!(std::fs::read_to_string(&toml)?, wanted);
        assert!(toml_install(&toml, Path::new("/new/pg"), &args)? == Change::Unchanged);
        toml_remove(&toml)?;
        assert_eq!(
            std::fs::read_to_string(&toml)?,
            "model = \"m\"\n\n# about the next one\n[mcp_servers.other]\ncommand = \"x\"\n"
        );
        let file = d.path().join("mcp.json");
        std::fs::write(
            &file,
            r#"{"mcpServers":{"paragma":{"command":"/old/pg","args":[],"env":{"PARAGMA_HOME":"/m"}}}}"#,
        )?;
        let c = Client { id: "claude", name: "x", files: vec![file.clone()], cli: None, installed: true };
        json_install(&c, &file, Path::new("/new/pg"))?;
        let v = read_json(&file)?;
        let entry = &v["mcpServers"][NAME];
        assert_eq!((&entry["command"], &entry["env"]["PARAGMA_HOME"]), (&json!("/new/pg"), &json!("/m")));
        Ok(())
    }
}
