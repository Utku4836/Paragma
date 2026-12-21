//! A WebDAV server (Nextcloud, ownCloud, a NAS, many hosts) as a place for
//! the memory: its files listed with PROPFIND, read with GET, written with
//! PUT (folders with MKCOL), removed with DELETE, through curl, as the
//! GitHub calls are. Many files go in one curl, `PARALLEL` at a time over
//! connections it keeps open (TLS once); a server that says it is busy
//! (429, 503) is waited for and asked again, and so is a file another client
//! holds locked while it writes it (423). The whole tree is listed in one
//! PROPFIND when the server allows it (Depth: infinity), else folder by
//! folder, each level at once. The password is kept by git's credential
//! helper (the system's key store) when there is one, else in pg's own
//! folder, never in the memory.

use super::store::{Listed, ReadBack, Store};
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub struct WebDav {
    /// The folder's address, without a / at the end.
    pub url: String,
    pub user: String,
    pub password: String,
    /// Where curl's bodies go meanwhile.
    pub scratch: PathBuf,
    /// Seconds one request may take (each try), `TIMEOUT` unless a test
    /// sets a shorter one.
    pub timeout: u64,
}

/// What one call answered.
struct Answer {
    code: u16,
    body: Vec<u8>,
}

/// One request of many sent together.
#[derive(Clone)]
struct Req {
    method: &'static str,
    url: String,
    headers: Vec<String>,
    body: Option<Vec<u8>>,
}

/// Requests a server answers at once, from one curl.
const PARALLEL: usize = 8;
/// Requests one curl is given (their files meanwhile on disk).
const CHUNK: usize = 200;
/// Seconds one request (one try of it) may take.
const TIMEOUT: u64 = 120;
/// A file another client is writing is locked (423): asked again this many
/// times, the wait doubling from `LOCKED_WAIT` each time.
const LOCKED_TRIES: u32 = 3;
const LOCKED_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

const PROPS: &[u8] = br#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getetag/><d:getcontentlength/><d:getlastmodified/></d:prop></d:propfind>"#;

/// A value as curl's config file takes it, in quotes.
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl WebDav {
    pub fn new(url: &str, user: &str, password: &str, scratch: PathBuf) -> WebDav {
        WebDav {
            url: url.trim_end_matches('/').to_string(),
            user: user.into(),
            password: password.into(),
            scratch,
            timeout: TIMEOUT,
        }
    }

    fn at(&self, rel: &str) -> String {
        if rel.is_empty() {
            return format!("{}/", self.url);
        }
        let path: Vec<String> = rel.split('/').map(encode).collect();
        format!("{}/{}", self.url, path.join("/"))
    }

    /// One request, asked again while the file is locked.
    fn call(&self, method: &str, url: &str, headers: &[&str], body: Option<&[u8]>) -> Result<Answer> {
        let mut wait = LOCKED_WAIT;
        let mut a = self.call_once(method, url, headers, body)?;
        for _ in 0..LOCKED_TRIES {
            if a.code != 423 {
                break;
            }
            std::thread::sleep(wait);
            wait *= 2;
            a = self.call_once(method, url, headers, body)?;
        }
        Ok(a)
    }

    /// One request; the body sent from a file, the answer read from one.
    fn call_once(&self, method: &str, url: &str, headers: &[&str], body: Option<&[u8]>) -> Result<Answer> {
        crate::sync::fsx::create_dir_all(&self.scratch)?;
        let n = format!("{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')', ' '], "");
        let out = self.scratch.join(format!("dav-out-{n}"));
        let input = self.scratch.join(format!("dav-in-{n}"));
        let mut config = format!(
            "url = {}\nrequest = \"{method}\"\nuser = {}\nsilent\nshow-error\noutput = {}\nwrite-out = \"%{{http_code}}\"\n",
            quoted(url),
            quoted(&format!("{}:{}", self.user, self.password)),
            quoted(&out.to_string_lossy())
        );
        for h in headers {
            config.push_str(&format!("header = {}\n", quoted(h)));
        }
        if let Some(b) = body {
            crate::sync::fsx::write(&input, b)?;
            config.push_str(&format!("data-binary = {}\n", quoted(&format!("@{}", input.to_string_lossy()))));
        }
        let mut child = Command::new("curl")
            .args(["--config", "-", "--max-time", &self.timeout.to_string(), "--retry", "2"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("run curl (is it installed?)")?;
        {
            use std::io::Write;
            child.stdin.take().context("curl's input")?.write_all(config.as_bytes())?;
        }
        let done = child.wait_with_output()?;
        let _ = std::fs::remove_file(&input);
        let body = std::fs::read(&out);
        let _ = std::fs::remove_file(&out);
        let code = String::from_utf8_lossy(&done.stdout).trim().parse::<u16>().unwrap_or(0);
        // Headers can say 200 even when the connection broke mid-body.
        if code == 0 || !done.status.success() {
            bail!("{} did not answer: {}", self.place(), String::from_utf8_lossy(&done.stderr).trim());
        }
        if code == 401 {
            bail!("{} refused the user name or password", self.place());
        }
        let body = if matches!(method, "GET" | "PROPFIND") && matches!(code, 200 | 207) {
            body.context("read WebDAV response")?
        } else {
            body.unwrap_or_default()
        };
        Ok(Answer { code, body })
    }

    /// Many requests, answered in their order: one curl for up to `CHUNK`
    /// of them, `PARALLEL` at a time, its connections kept between them.
    fn many(&self, reqs: Vec<Req>) -> Result<Vec<Answer>> {
        let mut out = Vec::with_capacity(reqs.len());
        let mut reqs = reqs.into_iter().peekable();
        while reqs.peek().is_some() {
            let chunk: Vec<Req> = reqs.by_ref().take(CHUNK).collect();
            out.extend(self.many_unlocked(chunk)?);
        }
        Ok(out)
    }

    /// Requests sent at once; those a lock refused (423) asked again, the
    /// answers kept in their order.
    fn many_unlocked(&self, reqs: Vec<Req>) -> Result<Vec<Answer>> {
        let mut answers = self.many_at_once(&reqs)?;
        let mut wait = LOCKED_WAIT;
        for _ in 0..LOCKED_TRIES {
            let locked: Vec<usize> = (0..answers.len()).filter(|&i| answers[i].code == 423).collect();
            if locked.is_empty() {
                break;
            }
            std::thread::sleep(wait);
            wait *= 2;
            let again: Vec<Req> = locked.iter().map(|&i| reqs[i].clone()).collect();
            for (i, a) in locked.into_iter().zip(self.many_at_once(&again)?) {
                answers[i] = a;
            }
        }
        Ok(answers)
    }

    fn many_at_once(&self, reqs: &[Req]) -> Result<Vec<Answer>> {
        if reqs.len() == 1 {
            let r = &reqs[0];
            let headers: Vec<&str> = r.headers.iter().map(String::as_str).collect();
            return Ok(vec![self.call_once(r.method, &r.url, &headers, r.body.as_deref())?]);
        }
        crate::sync::fsx::create_dir_all(&self.scratch)?;
        let n = format!("{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')', ' '], "");
        let file = |kind: &str, i: usize| self.scratch.join(format!("dav-{kind}-{n}-{i}"));
        let mut config = format!("parallel\nparallel-max = {PARALLEL}\nsilent\nshow-error\n");
        for (i, r) in reqs.iter().enumerate() {
            if i > 0 {
                config.push_str("next\n");
            }
            config.push_str(&format!(
                "url = {}\nrequest = \"{}\"\nuser = {}\noutput = {}\nwrite-out = \"%{{http_code}} {i}\\n\"\nmax-time = {}\nretry = 3\n",
                quoted(&r.url),
                r.method,
                quoted(&format!("{}:{}", self.user, self.password)),
                quoted(&file("out", i).to_string_lossy()),
                self.timeout
            ));
            for h in &r.headers {
                config.push_str(&format!("header = {}\n", quoted(h)));
            }
            if let Some(b) = &r.body {
                crate::sync::fsx::write(file("in", i), b)?;
                config
                    .push_str(&format!("data-binary = {}\n", quoted(&format!("@{}", file("in", i).to_string_lossy()))));
            }
        }
        let mut child = Command::new("curl")
            // Propagate a failed transfer even if another parallel request finishes last.
            .args(["--fail-early", "--config", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("run curl (is it installed?)")?;
        {
            use std::io::Write;
            child.stdin.take().context("curl's input")?.write_all(config.as_bytes())?;
        }
        let done = child.wait_with_output()?;
        let mut codes = vec![0u16; reqs.len()];
        for line in String::from_utf8_lossy(&done.stdout).lines() {
            if let Some((code, i)) = line.trim().split_once(' ')
                && let (Ok(code), Ok(i)) = (code.parse::<u16>(), i.parse::<usize>())
                && i < codes.len()
            {
                codes[i] = code;
            }
        }
        let mut out = Vec::with_capacity(reqs.len());
        let mut read_error = None;
        for (i, code) in codes.into_iter().enumerate() {
            let _ = std::fs::remove_file(file("in", i));
            let body = std::fs::read(file("out", i)).unwrap_or_else(|e| {
                if matches!(reqs[i].method, "GET" | "PROPFIND") && matches!(code, 200 | 207) {
                    read_error = Some(e);
                }
                Vec::new()
            });
            let _ = std::fs::remove_file(file("out", i));
            out.push(Answer { code, body });
        }
        // no answer at all: a curl too old for several at once (before
        // 7.66), or the server down: one at a time says which
        if out.iter().all(|a| a.code == 0) {
            return reqs
                .iter()
                .map(|r| {
                    let headers: Vec<&str> = r.headers.iter().map(String::as_str).collect();
                    self.call_once(r.method, &r.url, &headers, r.body.as_deref())
                })
                .collect();
        }
        if !done.status.success() || out.iter().any(|a| a.code == 0) {
            bail!("{} did not answer: {}", self.place(), String::from_utf8_lossy(&done.stderr).trim());
        }
        if let Some(e) = read_error {
            return Err(e).context("read WebDAV response");
        }
        if out.iter().any(|a| a.code == 401) {
            bail!("{} refused the user name or password", self.place());
        }
        Ok(out)
    }

    fn propfind_req(&self, rel: &str, depth: &str) -> Req {
        Req {
            method: "PROPFIND",
            url: self.at(rel),
            headers: vec![format!("Depth: {depth}"), "Content-Type: application/xml".into()],
            body: Some(PROPS.to_vec()),
        }
    }

    /// A PROPFIND's answer: each entry's path under the root, whether it is
    /// a folder, its stamp. A folder not there: nothing.
    fn listed(&self, rel: &str, a: &Answer) -> Result<Vec<(String, bool, String)>> {
        if a.code == 404 {
            return Ok(Vec::new());
        }
        if a.code != 207 {
            bail!("{} answered {} to listing {rel:?}", self.place(), a.code);
        }
        // (an address may be given encoded, /files/me%40example.com)
        let root = decode(&path_of(&self.url));
        Ok(multistatus(&a.body)
            .with_context(|| format!("the listing of {rel:?} from {}", self.place()))?
            .into_iter()
            .filter_map(|(href, dir, stamp)| {
                let path = decode(&path_of(&href));
                let rest = path.strip_prefix(&root)?.trim_matches('/').to_string();
                Some((rest, dir, stamp))
            })
            .collect())
    }

    fn one(&self, r: Req) -> Result<Answer> {
        let headers: Vec<&str> = r.headers.iter().map(String::as_str).collect();
        self.call(r.method, &r.url, &headers, r.body.as_deref())
    }

    /// The files and folders right under one folder.
    fn propfind(&self, rel: &str, depth: &str) -> Result<Vec<(String, bool, String)>> {
        let a = self.one(self.propfind_req(rel, depth))?;
        self.listed(rel, &a)
    }

    /// The folders of a file's path made, from the top.
    fn make_dirs(&self, rel: &str) -> Result<()> {
        let parts: Vec<&str> = rel.split('/').collect();
        for i in 1..parts.len() {
            let dir = parts[..i].join("/");
            let a = self.call("MKCOL", &self.at(&dir), &[], None)?;
            // 405: it is there already
            if !matches!(a.code, 201 | 405 | 301 | 200) {
                bail!("{} answered {} to making the folder {dir}", self.place(), a.code);
            }
        }
        Ok(())
    }

    /// The folders and the files right under `rel`, by their names.
    pub fn entries(&self, rel: &str) -> Result<(Vec<String>, Vec<String>)> {
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        let at = rel.trim_matches('/');
        for (path, is_dir, _) in self.propfind(at, "1")? {
            let name = match path.strip_prefix(at).map(|r| r.trim_start_matches('/')) {
                Some(n) if !n.is_empty() && !n.contains('/') => n.to_string(),
                _ => continue,
            };
            if is_dir { dirs.push(name) } else { files.push(name) }
        }
        dirs.sort_by_key(|s| s.to_lowercase());
        Ok((dirs, files))
    }

    /// A folder made at `rel` (and those above it).
    pub fn make_folder(&self, rel: &str) -> Result<()> {
        self.make_dirs(&format!("{}/x", rel.trim_matches('/')))
    }

    /// Checks the address and the sign-in: the folder made when missing.
    pub fn check(&self) -> Result<()> {
        let a = self.call("PROPFIND", &self.at(""), &["Depth: 0"], None)?;
        match a.code {
            207 => Ok(()),
            404 => {
                let m = self.call("MKCOL", &self.at(""), &[], None)?;
                if !matches!(m.code, 201 | 405) {
                    bail!("{} answered {} to making the memory's folder", self.place(), m.code);
                }
                Ok(())
            }
            c => bail!("{} answered {c}: is it a WebDAV address?", self.place()),
        }
    }
}

impl Store for WebDav {
    fn list(&self) -> Result<Vec<Listed>> {
        let mut out = Vec::new();
        let mut level = vec![String::new()];
        // everything at once, when the server allows it
        let a = self.one(self.propfind_req("", "infinity"))?;
        if a.code == 207 {
            let all = self.listed("", &a)?;
            // a server that took it as Depth: 1 lists nothing below the
            // first folders: those are then asked for, as below
            let deeper = all.iter().any(|(rel, _, _)| rel.contains('/'));
            let mut first = Vec::new();
            for (rel, dir, stamp) in all {
                if rel.is_empty() || super::managed_area(&rel) {
                    continue;
                }
                if !dir {
                    out.push(Listed { rel, stamp, settled: true });
                } else if !deeper {
                    first.push(rel);
                }
            }
            if deeper || first.is_empty() {
                return Ok(out);
            }
            level = first;
        }
        // folder by folder (many servers refuse a listing of everything),
        // each level's folders asked at once
        while !level.is_empty() {
            let answers = self.many(level.iter().map(|d| self.propfind_req(d, "1")).collect())?;
            let mut deeper = Vec::new();
            for (dir, a) in level.iter().zip(answers) {
                for (rel, is_dir, stamp) in self.listed(dir, &a)? {
                    if rel == *dir || rel.is_empty() || super::managed_area(&rel) {
                        continue;
                    }
                    if is_dir {
                        deeper.push(rel);
                    } else {
                        out.push(Listed { rel, stamp, settled: true });
                    }
                }
            }
            level = deeper;
        }
        Ok(out)
    }

    fn read_many(&self, rels: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        let gets = rels.iter().map(|r| Req { method: "GET", url: self.at(r), headers: Vec::new(), body: None });
        rels.iter()
            .zip(self.many(gets.collect())?)
            .map(|(rel, a)| match a.code {
                200 => Ok(Some(a.body)),
                404 => Ok(None),
                c => bail!("{} answered {c} to reading {rel}", self.place()),
            })
            .collect()
    }

    fn write_many(&self, files: &[(String, Vec<u8>)]) -> Result<Vec<String>> {
        let put = |which: &[usize]| {
            self.many(
                which
                    .iter()
                    .map(|&i| Req {
                        method: "PUT",
                        url: self.at(&files[i].0),
                        headers: Vec::new(),
                        body: Some(files[i].1.clone()),
                    })
                    .collect(),
            )
        };
        let all: Vec<usize> = (0..files.len()).collect();
        let mut codes: Vec<u16> = put(&all)?.into_iter().map(|a| a.code).collect();
        // their folders not there yet: made, a level at a time, then again
        let missing: Vec<usize> = all.iter().copied().filter(|&i| matches!(codes[i], 404 | 409)).collect();
        if !missing.is_empty() {
            let mut dirs: BTreeSet<String> = BTreeSet::new();
            for &i in &missing {
                let parts: Vec<&str> = files[i].0.split('/').collect();
                for k in 1..parts.len() {
                    dirs.insert(parts[..k].join("/"));
                }
            }
            let deepest = dirs.iter().map(|d| d.matches('/').count()).max().unwrap_or(0);
            for level in 0..=deepest {
                let these: Vec<&String> = dirs.iter().filter(|d| d.matches('/').count() == level).collect();
                let made = self.many(
                    these
                        .iter()
                        .map(|d| Req { method: "MKCOL", url: self.at(d), headers: Vec::new(), body: None })
                        .collect(),
                )?;
                for (d, a) in these.iter().zip(made) {
                    if !matches!(a.code, 201 | 405 | 301 | 200) {
                        bail!("{} answered {} to making the folder {d}", self.place(), a.code);
                    }
                }
            }
            for (&i, a) in missing.iter().zip(put(&missing)?) {
                codes[i] = a.code;
            }
        }
        for (i, c) in codes.iter().enumerate() {
            if !matches!(c, 200 | 201 | 204) {
                bail!("{} answered {c} to writing {}", self.place(), files[i].0);
            }
        }
        // each read back, then its stamp there now
        let back = self.read_many(&files.iter().map(|f| f.0.clone()).collect::<Vec<_>>())?;
        let wrong: Vec<String> = files
            .iter()
            .zip(back)
            .filter(|((_, bytes), b)| b.as_deref() != Some(bytes.as_slice()))
            .map(|((rel, _), _)| rel.clone())
            .collect();
        if !wrong.is_empty() {
            return Err(ReadBack { rels: wrong, place: self.place() }.into());
        }
        // their stamps: from one listing of everything when there are many
        if files.len() > 8 {
            let stamps: std::collections::HashMap<String, String> =
                self.list()?.into_iter().map(|l| (l.rel, l.stamp)).collect();
            if files.iter().all(|f| stamps.contains_key(&f.0)) {
                return Ok(files.iter().map(|f| stamps[&f.0].clone()).collect());
            }
        }
        let answers = self.many(files.iter().map(|f| self.propfind_req(&f.0, "0")).collect())?;
        files
            .iter()
            .zip(answers)
            .map(|(f, a)| Ok(self.listed(&f.0, &a)?.into_iter().next().map(|(_, _, s)| s).unwrap_or_default()))
            .collect()
    }

    fn read(&self, rel: &str) -> Result<Vec<u8>> {
        let a = self.call("GET", &self.at(rel), &[], None)?;
        if a.code != 200 {
            bail!("{} answered {} to reading {rel}", self.place(), a.code);
        }
        Ok(a.body)
    }

    fn read_opt(&self, rel: &str) -> Result<Option<Vec<u8>>> {
        let a = self.call("GET", &self.at(rel), &[], None)?;
        match a.code {
            200 => Ok(Some(a.body)),
            404 => Ok(None),
            c => bail!("{} answered {c} to reading {rel}", self.place()),
        }
    }

    fn write(&self, rel: &str, bytes: &[u8]) -> Result<String> {
        let mut a = self.call("PUT", &self.at(rel), &[], Some(bytes))?;
        if a.code == 404 || a.code == 409 {
            // its folder is not there yet
            self.make_dirs(rel)?;
            a = self.call("PUT", &self.at(rel), &[], Some(bytes))?;
        }
        if !matches!(a.code, 200 | 201 | 204) {
            bail!("{} answered {} to writing {rel}", self.place(), a.code);
        }
        if self.read(rel)? != bytes {
            return Err(ReadBack { rels: vec![rel.to_string()], place: self.place() }.into());
        }
        Ok(self.propfind(rel, "0")?.into_iter().next().map(|(_, _, s)| s).unwrap_or_default())
    }

    fn remove(&self, rel: &str) -> Result<()> {
        let a = self.call("DELETE", &self.at(rel), &[], None)?;
        if !matches!(a.code, 200 | 204 | 404) {
            bail!("{} answered {} to removing {rel}", self.place(), a.code);
        }
        Ok(())
    }

    fn place(&self) -> String {
        self.url.clone()
    }
}

/// The path part of an address ("/remote.php/dav/files/me/Paragma").
fn path_of(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    match rest.find('/') {
        Some(i) if url.contains("://") => rest[i..].to_string(),
        _ if url.starts_with('/') => url.to_string(),
        _ => String::new(),
    }
    .trim_end_matches('/')
    .to_string()
}

/// A path segment as an address carries it.
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let digit = |at: usize| b.get(at).and_then(|c| (*c as char).to_digit(16));
        if b[i] == b'%'
            && let (Some(high), Some(low)) = (digit(i + 1), digit(i + 2))
        {
            out.push((high * 16 + low) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A multistatus answer: each entry's address, whether it is a folder,
/// and its stamp (ETag, else time and size). An answer that is broken or cut
/// off is an error: the files it leaves out were not taken out.
pub fn multistatus(xml: &[u8]) -> Result<Vec<(String, bool, String)>> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_reader(xml);
    let mut out = Vec::new();
    let (mut href, mut dir, mut etag, mut size, mut modified) =
        (String::new(), false, String::new(), String::new(), String::new());
    let mut field = String::new();
    let mut buf = Vec::new();
    let mut whole = false;
    loop {
        match r.read_event_into(&mut buf).context("not a WebDAV answer")? {
            Event::Start(e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "response" {
                    (href, dir, etag, size, modified) =
                        (String::new(), false, String::new(), String::new(), String::new());
                }
                if name == "collection" {
                    dir = true;
                }
                field = name;
            }
            Event::Empty(e) => {
                if e.local_name().as_ref().eq_ignore_ascii_case(b"collection") {
                    dir = true;
                }
            }
            Event::Text(t) => {
                let text = t.unescape().context("not a WebDAV answer")?;
                match field.as_str() {
                    "href" => href.push_str(text.trim()),
                    "getetag" => etag.push_str(text.trim()),
                    "getcontentlength" => size.push_str(text.trim()),
                    "getlastmodified" => modified.push_str(text.trim()),
                    _ => {}
                }
            }
            Event::End(e) => {
                whole |= e.local_name().as_ref().eq_ignore_ascii_case(b"multistatus");
                if e.local_name().as_ref().eq_ignore_ascii_case(b"response") && !href.is_empty() {
                    let stamp =
                        if etag.is_empty() { format!("{modified}-{size}") } else { etag.trim_matches('"').to_string() };
                    out.push((href.clone(), dir, stamp));
                }
                field.clear();
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if !whole {
        bail!("the WebDAV answer is cut off");
    }
    Ok(out)
}

// ---------- the password, kept out of the memory ----------

/// The parts git's credential helper knows an address by.
fn credential_input(url: &str, user: &str, password: Option<&str>) -> String {
    let (protocol, rest) = url.split_once("://").unwrap_or(("https", url));
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut s = format!("protocol={protocol}\nhost={host}\npath={path}\nusername={user}\n");
    if let Some(p) = password {
        s.push_str(&format!("password={p}\n"));
    }
    s.push('\n');
    s
}

fn credential(action: &str, input: &str) -> Option<String> {
    let mut child = Command::new("git")
        .args(["-c", "credential.useHttpPath=true", "credential", action])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    {
        use std::io::Write;
        child.stdin.take()?.write_all(input.as_bytes()).ok()?;
    }
    let out = child.wait_with_output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// pg's own place for it, when the system has no key store for git.
fn file(home: &crate::project::Home) -> PathBuf {
    super::dir(home).join("webdav.json")
}

/// Keeps the password: in the system's key store, else in pg's folder.
pub fn save_password(home: &crate::project::Home, url: &str, user: &str, password: &str) -> Result<()> {
    let _ = credential("approve", &credential_input(url, user, Some(password)));
    if password_of(home, url, user).as_deref() == Some(password) {
        return Ok(());
    }
    let v = serde_json::json!({ "url": url, "user": user, "password": password });
    crate::project::files::write_atomic(&file(home), v.to_string().as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(file(home), std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn password_of(home: &crate::project::Home, url: &str, user: &str) -> Option<String> {
    if let Some(out) = credential("fill", &credential_input(url, user, None))
        && let Some(p) = out.lines().find_map(|l| l.strip_prefix("password="))
        && !p.is_empty()
    {
        return Some(p.to_string());
    }
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file(home)).ok()?).ok()?;
    (v["url"].as_str() == Some(url) && v["user"].as_str() == Some(user))
        .then(|| v["password"].as_str().map(str::to_string))
        .flatten()
}

pub fn forget_password(home: &crate::project::Home, url: &str, user: &str) {
    let _ = credential("reject", &credential_input(url, user, None));
    let _ = std::fs::remove_file(file(home));
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/sync/webdav.rs"]
mod tests;
