//! Bounded credential-bearing HTTPS requests through the same deployed TLS
//! dependency as existing sync. Nothing inherits browser cookies or local Git
//! credentials. Do not echo paths, upstream errors, headers or request data.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
};

pub struct Reply {
    pub status: u16,
    pub data: Value,
    pub etag: Option<String>,
}

pub fn curl_json(method: &str, url: &str, bearer: Option<&str>, body: Option<(&str, &str)>) -> Result<(u16, Value)> {
    let reply = details(method, url, bearer, body, None)?;
    Ok((reply.status, reply.data))
}

pub fn details(
    method: &str,
    url: &str,
    bearer: Option<&str>,
    body: Option<(&str, &str)>,
    etag: Option<&str>,
) -> Result<Reply> {
    parse(curl(method, url, bearer, body, false, etag)?)
}

pub fn replica_json(url: &str, token: &str, body: &Value, fixture: bool) -> Result<(u16, Value)> {
    let reply = parse(curl("POST", url, Some(token), Some(("application/json", &body.to_string())), fixture, None)?)?;
    Ok((reply.status, reply.data))
}

fn parse(text: String) -> Result<Reply> {
    let (payload, headers) = text.rsplit_once('\n').context("invalid HTTPS reply")?;
    let fields: Vec<_> = headers.split('\t').collect();
    ensure!(fields.len() == 5, "the installed curl does not support bounded provider status metadata");
    let status = fields[0].parse::<u16>()?;
    let retry = fields[2].parse::<u64>().ok();
    let reset = fields[3].parse::<i64>().ok().map(|t| t.saturating_sub(crate::output::now()).max(1) as u64);
    if status == 429 || status == 403 && (retry.is_some() || fields[4] == "0") {
        let delay = retry.or_else(|| (fields[4] == "0").then_some(reset).flatten()).unwrap_or(60).clamp(1, 86_400);
        return Err(super::idle::ProviderBackoff(std::time::Duration::from_secs(delay)).into());
    }
    let data = if (200..300).contains(&status) && !payload.is_empty() {
        serde_json::from_str(payload)?
    } else {
        serde_json::from_str(payload).unwrap_or(Value::Null)
    };
    Ok(Reply { status, data, etag: valid_etag(fields[1]).then(|| fields[1].to_string()) })
}

fn valid_etag(value: &str) -> bool {
    let raw = value.strip_prefix("W/").unwrap_or(value);
    (2..=128).contains(&raw.len())
        && raw.starts_with('"')
        && raw.ends_with('"')
        && raw[1..raw.len() - 1].bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r"))
}

fn curl(
    method: &str,
    url: &str,
    bearer: Option<&str>,
    body: Option<(&str, &str)>,
    fixture: bool,
    etag: Option<&str>,
) -> Result<String> {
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
    if let Some(etag) = etag.filter(|v| valid_etag(v)) {
        config.push_str(&format!("header={}\n", quote(&format!("If-None-Match: {etag}"))));
    }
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
            "\n%{http_code}\t%header{etag}\t%header{retry-after}\t%header{x-ratelimit-reset}\t%header{x-ratelimit-remaining}",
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_metadata_keeps_a_conditional_replica_and_rate_window_distinct() {
        let unchanged = parse("\n304\tW/\"synthetic-tag\"\t\t\t".into()).unwrap();
        assert_eq!(unchanged.status, 304);
        assert_eq!(unchanged.etag.as_deref(), Some("W/\"synthetic-tag\""));
        let delayed = parse("{}\n429\t\t90\t\t".into()).err().unwrap();
        assert_eq!(delayed.downcast_ref::<super::super::idle::ProviderBackoff>().unwrap().0.as_secs(), 90);
        let reset = crate::output::now() + 70;
        let delayed = parse(format!("{{}}\n403\t\t\t{reset}\t0")).err().unwrap();
        let suggested = delayed.downcast_ref::<super::super::idle::ProviderBackoff>().unwrap().0.as_secs();
        assert!((65..=70).contains(&suggested));
        let denied = parse(format!("{{}}\n403\t\t\t{reset}\t10")).unwrap();
        assert_eq!(denied.status, 403);
    }
}
