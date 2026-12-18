//! Owner-operated control plane. This code is never exposed as an agent
//! command. GitHub user authorization proves an account ID only; the
//! short-lived user token is not installed, stored, or used as MCP access.
use super::{
    auth::{self, Config},
    binding::{Binding, Candidate},
    github::GitHub,
    transport::curl_json,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    fs::OpenOptions,
    io::{self, IsTerminal, Write},
    path::Path,
    time::{Duration, Instant},
};

const DEVICE: &str = "https://github.com/login/device";
const DEVICE_CODE: &str = "https://github.com/login/device/code";
const ACCESS_TOKEN: &str = "https://github.com/login/oauth/access_token";
const PROFILE: &str = "https://api.github.com/user";

fn app_client_id(value: &str) -> bool {
    (8..=128).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn sign_in(client_id: &str) -> Result<u64> {
    ensure!(app_client_id(client_id), "invalid GitHub App client ID");
    let form = format!("client_id={}", auth::percent(client_id));
    let (status, challenge) = curl_json("POST", DEVICE_CODE, None, Some(("application/x-www-form-urlencoded", &form)))?;
    ensure!(status == 200 && challenge["verification_uri"] == DEVICE, "GitHub device authorization is unavailable");
    let code = challenge["user_code"]
        .as_str()
        .filter(|c| {
            (8..=16).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        })
        .context("GitHub supplied an unexpected device authorization code")?;
    let session = challenge["device_code"]
        .as_str()
        .filter(|c| {
            (24..=128).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .context("GitHub supplied an unexpected authorization session")?;
    let expires = challenge["expires_in"]
        .as_u64()
        .filter(|t| (1..=1800).contains(t))
        .context("GitHub supplied an unexpected expiry")?;
    let mut interval = challenge["interval"]
        .as_u64()
        .filter(|t| (1..=120).contains(t))
        .context("GitHub supplied an unexpected polling interval")?;
    println!("Sign in only at {DEVICE} with your GitHub account, then enter {code}. Do not paste a token here.");
    io::stdout().flush()?;
    let due = Instant::now() + Duration::from_secs(expires);
    let poll = format!(
        "client_id={}&device_code={}&grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code",
        auth::percent(client_id),
        auth::percent(session)
    );
    while Instant::now() + Duration::from_secs(interval) < due {
        std::thread::sleep(Duration::from_secs(interval));
        let (status, value) =
            curl_json("POST", ACCESS_TOKEN, None, Some(("application/x-www-form-urlencoded", &poll)))?;
        ensure!(status == 200, "GitHub sign-in did not complete");
        match value["error"].as_str() {
            Some("authorization_pending") => continue,
            Some("slow_down") => {
                interval = interval.saturating_add(5);
                continue;
            }
            Some("access_denied" | "expired_token") => bail!("GitHub sign-in was cancelled or expired"),
            Some(_) => bail!("GitHub did not authorize this sign-in"),
            None => (),
        }
        let token = value["access_token"]
            .as_str()
            .filter(|s| {
                (24..=8192).contains(&s.len())
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
            .context("GitHub did not return a usable account authorization")?;
        let (status, account) = curl_json("GET", PROFILE, Some(token), None)?;
        ensure!(status == 200 && account["type"] == "User", "GitHub did not verify a personal account");
        return account["id"].as_u64().filter(|id| *id > 0).context("GitHub did not verify a stable account ID");
    }
    bail!("GitHub sign-in expired; start the owner setup again")
}

fn locate<'a>(config: &'a Config, client_id: &str, owner: u64, user: bool) -> Result<(usize, &'a Binding)> {
    let mut clients =
        config.clients.iter().enumerate().filter(|(_, c)| {
            c.github_owner_id == owner && c.client_id == client_id && c.expires_at > crate::output::now()
        });
    let (index, client) =
        clients.next().context("the signed-in GitHub account has no current grant for this client")?;
    ensure!(clients.next().is_none(), "several subjects match this client; have the operator disambiguate the grants");
    let binding = if user { client.user.as_ref() } else { client.project.as_ref() }
        .filter(|b| b.read)
        .context("this account has no grant for the selected scope")?;
    Ok((index, binding))
}

fn apply_choice(raw: &mut Value, index: usize, user: bool, approved: &Candidate) -> Result<()> {
    let binding = raw
        .get_mut("clients")
        .and_then(Value::as_array_mut)
        .and_then(|entries| entries.get_mut(index))
        .and_then(|c| c.get_mut(if user { "user" } else { "project" }))
        .and_then(Value::as_object_mut)
        .context("owner grant changed")?;
    ensure!(
        binding
            .get("candidates")
            .and_then(Value::as_array)
            .is_some_and(|v| v.iter().any(|r| r["id"].as_u64() == Some(approved.id))),
        "destination is no longer approved"
    );
    binding.insert("owner_choice".into(), Value::from(approved.id));
    binding.insert("owner_selected_at".into(), Value::from(crate::output::now()));
    Ok(())
}

pub fn run(path: &Path, client_id: &str, user: bool) -> Result<()> {
    ensure!(io::stdin().is_terminal() && io::stdout().is_terminal(), "owner setup requires an interactive terminal");
    let path = std::path::absolute(path)?;
    let baseline = auth::read_private(&path, 256 * 1024)?;
    let config = Config::load(&path)?;
    ensure!(!config.fixture, "fixture services cannot open a real GitHub sign-in");
    let gh = config.github.as_ref().context("GitHub App is not configured")?;
    let device_id = gh
        .device_client_id
        .as_deref()
        .context("the operator must enable device authorization for the configured GitHub App")?;
    let owner = sign_in(device_id)?;
    ensure!(auth::read_private(&path, 256 * 1024)? == baseline, "service grants changed; restart setup");
    let (index, binding) = locate(&config, client_id, owner, user)?;
    let mut choices = Vec::new();
    for candidate in &binding.candidates {
        // Do not list candidates that the provider no longer verifies.
        if let Ok(probe) = GitHub::probe(&config, &config.clients[index], candidate, user, None) {
            choices.push((candidate, probe.brief.last_synced_at));
        }
    }
    ensure!(
        !choices.is_empty(),
        "no private authorized destination can be verified; have the operator check the repository setup"
    );
    let now = choices.iter().filter_map(|(_, date)| *date).max();
    let sole_latest = now.is_some() && choices.iter().filter(|(_, date)| *date == now).count() == 1;
    let label = if user { "User" } else { "Project" };
    println!("Verified GitHub identity. Choose the {label} memory destination for this client:");
    for (i, (choice, date)) in choices.iter().enumerate() {
        let text = date.map(crate::output::date_time).unwrap_or_else(|| "unknown".into());
        println!(
            "  {}. {} · GitHub · {} · last synced {}{}",
            i + 1,
            choice.alias,
            choice.repository,
            text,
            if sole_latest && *date == now { " (newest verified)" } else { "" }
        );
    }
    let entry = if choices.len() == 1 {
        1
    } else {
        print!("Select a destination number (Enter cancels): ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        let Ok(number) = answer.trim().parse::<usize>() else { bail!("No destination was bound") };
        number
    };
    let (approved, _) = choices
        .get(entry.checked_sub(1).context("invalid destination number")?)
        .context("invalid destination number")?;
    print!("Bind {label} to {} for this client? Type yes to confirm: ", approved.repository);
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    ensure!(answer.trim().eq_ignore_ascii_case("yes"), "No destination was bound");
    // Serialize cooperating owner setup writers and never persist a choice
    // against a service configuration that changed while consent was pending.
    let guard = path.with_extension("owner-setup.lock");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let lock = options.open(guard)?;
    ensure!(lock.metadata()?.is_file(), "invalid owner setup lock");
    lock.try_lock().map_err(|_| anyhow::anyhow!("another owner setup is completing; try again"))?;
    ensure!(
        auth::read_private(&path, 256 * 1024)? == baseline,
        "service grants changed before confirmation; nothing was bound"
    );
    let fresh = Config::load(&path)?;
    let (current, still_approved) = locate(&fresh, client_id, owner, user)?;
    ensure!(
        current == index && still_approved.candidates.iter().any(|c| c == *approved),
        "the destination is no longer approved"
    );
    GitHub::probe(&fresh, &fresh.clients[index], approved, user, None)?;
    ensure!(
        auth::read_private(&path, 256 * 1024)? == baseline,
        "service grants changed during validation; nothing was bound"
    );
    let mut raw: Value = serde_json::from_slice(&baseline)?;
    apply_choice(&mut raw, index, user, approved)?;
    let mut data = serde_json::to_vec_pretty(&raw)?;
    data.push(b'\n');
    crate::project::files::write_private_durable(&path, &data)?;
    println!("Bound {label} to {} for this client. Other scopes were not changed.", approved.repository);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn supports_documented_dotted_github_app_client_id() {
        // Shape used in GitHub's public Apps API examples; synthetic value.
        assert!(app_client_id("Iv1.fixture123456"));
        assert!(app_client_id("Iv23fixtureApp"));
    }

    #[test]
    fn a_verified_owner_can_select_one_scope_without_editing_the_other_grant() {
        let mk =
            |id, owner, name, source| json!({"id":id,"owner":owner,"alias":"Memory","repository":name,"source":source});
        let project = mk(23, 74, "example/Atlas-memory", Some(11));
        let alternate = mk(24, 74, "example/Alternate", Some(11));
        let user = mk(37, 18, "example/Owner", Option::<u64>::None);
        let mut setup = json!({"listen":"127.0.0.1:8764","resource":"http://127.0.0.1:8764/mcp","fixture":true,"storage":"/tmp/synthetic-onboarding",
            "clients":[{"client_id":"sample-client","subject":"isolated-owner","expires_at":4102444800i64,
                "github_owner_id":18,"project_repository_owner_id":74,"project_source_repository":"example/Atlas","project_source_id":11,
                "project":{"read":true,"write":false,"replicate":false,"await_owner":true,"candidates":[project,alternate]},
                "user":{"read":true,"write":false,"replicate":false,"await_owner":true,"candidates":[user]}}]});
        let config: Config = serde_json::from_value(setup.clone()).unwrap();
        // Synthetic issuer result: identify the GitHub account before exposing
        // its choices. No device endpoint, network request or real token used.
        assert!(locate(&config, "sample-client", 20, false).is_err());
        let (index, project) = locate(&config, "sample-client", 18, false).unwrap();
        assert!(matches!(project.pick(), super::super::binding::Selection::Ask(_)));
        let before = setup["clients"][0]["user"].clone();
        apply_choice(&mut setup, index, false, &project.candidates[1]).unwrap();
        assert_eq!(setup["clients"][0]["user"], before);
        let now: Config = serde_json::from_value(setup).unwrap();
        assert!(
            matches!(locate(&now,"sample-client",18,false).unwrap().1.pick(),super::super::binding::Selection::Chosen(c) if c.id==24)
        );
        assert!(matches!(
            locate(&now, "sample-client", 18, true).unwrap().1.pick(),
            super::super::binding::Selection::Ask(_)
        ));
    }
}
