//! Whether npm has a newer pg than this one, for the brief.

use crate::project::Home;
use serde_json::Value;

/// The newest pg on npm, looked up at most once a day in the background
/// (`pg latest`), kept in `<home>/latest`: "0.7.3 <when looked>".
const LATEST: &str = "latest";

/// How this pg is updated and taken out, by the way it was installed.
pub fn commands() -> (String, String) {
    let exe = std::env::current_exe().and_then(|e| e.canonicalize()).unwrap_or_default();
    // npm keeps it inside its package's folder
    if exe.components().any(|c| c.as_os_str() == "node_modules") {
        return ("npm install -g paragma@latest".into(), "npm uninstall -g paragma".into());
    }
    let scripts = "https://raw.githubusercontent.com/Utku4836/Paragma/main";
    let update = if cfg!(windows) {
        format!("irm {scripts}/install.ps1 | iex")
    } else {
        format!("curl -fsSL {scripts}/install.sh | sh")
    };
    (update, format!("delete {}", exe.display()))
}

/// A line for the brief when npm has a newer pg than this one.
pub fn newer_line(home: &Home) -> Option<String> {
    if let Some(line) = crate::sync::format::newer_line(&crate::sync::Status::load(home)) {
        return Some(line);
    }
    let text = std::fs::read_to_string(home.root.join(LATEST)).ok()?;
    let latest = text.split_whitespace().next()?;
    let num = crate::sync::format::numbers;
    (num(latest) > num(env!("CARGO_PKG_VERSION"))).then(|| {
        format!(
            "pg {latest} is out (this is {}): {} (what changed: github.com/Utku4836/Paragma/releases)",
            env!("CARGO_PKG_VERSION"),
            commands().0
        )
    })
}

/// Once a day, in the background: npm's newest pg looked up. Not with a
/// memory kept offline (PARAGMA_NO_SYNC) or somewhere else (tests).
pub fn check_latest_later(home: &Home) {
    if std::env::var_os("PARAGMA_NO_SYNC").is_some() || std::env::var_os("PARAGMA_HOME").is_some_and(|h| !h.is_empty())
    {
        return;
    }
    let path = home.root.join(LATEST);
    let looked = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.split_whitespace().nth(1).and_then(|w| w.parse::<i64>().ok()))
        .unwrap_or(0);
    if crate::output::now() - looked < 86_400 {
        return;
    }
    // looked now, so a second command does not start a second look
    let old = std::fs::read_to_string(&path).ok().and_then(|t| t.split_whitespace().next().map(str::to_string));
    let _ = crate::safe::write_plain(
        &path,
        format!(
            "{} {}
",
            old.as_deref().unwrap_or("0"),
            crate::output::now()
        ),
    );
    let Ok(exe) = std::env::current_exe() else { return };
    let mut c = std::process::Command::new(exe);
    c.arg("latest")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _ = crate::sync::detach(&mut c);
}

/// npm's newest pg, written to `<home>/latest`.
pub fn look_up_latest(home: &Home) {
    let Ok(o) = std::process::Command::new("curl")
        .args(["-s", "--max-time", "10", "https://registry.npmjs.org/paragma/latest"])
        .output()
    else {
        return;
    };
    let v: Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
    if let Some(version) = v["version"].as_str() {
        let _ = crate::safe::write_plain(
            home.root.join(LATEST),
            format!(
                "{version} {}
",
                crate::output::now()
            ),
        );
    }
}
