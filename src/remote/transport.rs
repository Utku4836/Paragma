//! Bounded credential-bearing HTTPS requests through the same deployed TLS
//! dependency as existing sync. Nothing inherits browser cookies or local Git
//! credentials. Do not echo paths, upstream errors, headers or request data.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
};

pub fn curl_json(method: &str, url: &str, bearer: Option<&str>, body: Option<(&str, &str)>) -> Result<(u16, Value)> {
    parse(curl(method, url, bearer, body, false)?)
}

pub fn replica_json(url: &str, token: &str, body: &Value, fixture: bool) -> Result<(u16, Value)> {
    parse(curl("POST", url, Some(token), Some(("application/json", &body.to_string())), fixture)?)
}

fn parse(text: String) -> Result<(u16, Value)> {
    let (payload, code) = text.rsplit_once('\n').context("invalid HTTPS reply")?;
    let code = code.parse::<u16>()?;
    let json =
        if (200..300).contains(&code) && !payload.is_empty() { serde_json::from_str(payload)? } else { Value::Null };
    Ok((code, json))
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r"))
}

fn curl(method: &str, url: &str, bearer: Option<&str>, body: Option<(&str, &str)>, fixture: bool) -> Result<String> {
    let uri = super::auth::absolute_url(url, fixture)?;
    if fixture {
        ensure!(
            uri.scheme_str() == Some("http") && uri.path() == "/replica" && uri.query().is_none(),
            "fixture transport is loopback only"
        );
    }
    let proto = if fixture { "=http" } else { "=https" };
    ensure!(matches!(method, "GET" | "POST" | "PATCH"), "unsupported provider operation");
    let mut config = format!(
        "url={}\nrequest={}\nheader=\"Accept: application/json\"\nheader=\"User-Agent: Paragma-remote\"\n",
        quote(url),
        quote(method)
    );
    if let Some(token) = bearer {
        config.push_str(&format!("header={}\n", quote(&format!("Authorization: Bearer {token}"))));
    }
    if let Some((content, data)) = body {
        config.push_str(&format!(
            "header={}\ndata-binary={}\n",
            quote(&format!("Content-Type: {content}")),
            quote(data)
        ));
    }
    let mut command = Command::new("curl");
    command.arg("--disable");
    if fixture {
        command.args(["--noproxy", "*"]);
    }
    let mut child = command
        .args([
            "--silent",
            "--proto",
            proto,
            "--connect-timeout",
            "4",
            "--max-time",
            "12",
            "--max-filesize",
            "8388608",
            "--write-out",
            "\n%{http_code}",
            "--config",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("start HTTPS transport")?;
    let send = child.stdin.take().context("HTTPS transport input")?.write_all(config.as_bytes());
    let mut output = Vec::new();
    let read = child.stdout.take().context("HTTPS transport output")?.take(8_388_640).read_to_end(&mut output);
    if send.is_err() || read.is_err() || output.len() >= 8_388_640 {
        let _ = child.kill();
    }
    let code = child.wait()?;
    send?;
    read?;
    ensure!(code.success() && output.len() < 8_388_640, "the HTTPS provider could not be reached");
    Ok(String::from_utf8(output)?)
}
