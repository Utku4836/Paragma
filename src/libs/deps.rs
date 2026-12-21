//! The libraries a code folder uses, at the versions it uses, and where
//! their source already is on this computer: Rust (Cargo.lock and cargo's
//! registry), JavaScript and TypeScript (node_modules), Go (go.mod and the
//! module cache), Python (the virtual environment's site-packages).
//! Nothing is downloaded.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One library a folder uses.
#[derive(Clone, Debug, PartialEq)]
pub struct Dep {
    /// rust, npm, go, python
    pub eco: &'static str,
    /// As the project names it: tree-sitter, @types/node, github.com/spf13/cobra, requests.
    pub name: String,
    pub version: String,
    /// The folder of its source; None when it is not on this computer.
    pub dir: Option<PathBuf>,
    /// Named by the project itself (not only by another library).
    pub direct: bool,
    /// Rust: the features the project asks for, and whether the default
    /// ones come too; None when they cannot be told.
    pub features: Option<(Vec<String>, bool)>,
}

impl Dep {
    /// Rust: the features turned on (asked for, and the crate's defaults
    /// unless turned off); None when they cannot be told. Reads the
    /// crate's Cargo.toml, so only when a feature is to be shown.
    pub fn features_on(&self) -> Option<HashSet<String>> {
        let (asked, defaults) = self.features.as_ref()?;
        let table = self.dir.as_ref().map(|d| crate_features(d)).unwrap_or_default();
        let mut on: HashSet<String> = HashSet::new();
        let mut next: Vec<String> = asked.clone();
        if *defaults {
            next.push("default".into());
        }
        // a feature turns others on
        while let Some(f) = next.pop() {
            if let Some(more) = table.get(&f).filter(|_| !on.contains(&f)) {
                next.extend(more.iter().filter(|m| !m.contains([':', '/'])).cloned());
            }
            on.insert(f);
        }
        Some(on)
    }

    /// The name as code writes it: tree_sitter, cobra, requests.
    pub fn code_name(&self) -> String {
        match self.eco {
            "rust" => self.name.replace('-', "_"),
            "go" => self.name.rsplit('/').next().unwrap_or(&self.name).to_string(),
            "python" => self.name.to_lowercase().replace('-', "_"),
            _ => self.name.clone(),
        }
    }

    /// Whether a word of a query or an error names this library.
    pub fn named_by(&self, word: &str) -> bool {
        let w = word.to_lowercase().replace('-', "_");
        let n = self.name.to_lowercase().replace('-', "_");
        w == n || w == self.code_name().to_lowercase() || n.rsplit('/').next() == Some(w.as_str())
    }
}

/// The libraries of a folder: those it names first.
pub fn of(dir: &Path) -> Vec<Dep> {
    let mut out = Vec::new();
    if dir.join("Cargo.toml").exists() {
        out.extend(rust(dir));
    }
    if dir.join("package.json").exists() {
        out.extend(npm(dir));
    }
    if dir.join("go.mod").exists() {
        out.extend(go(dir));
    }
    if ["requirements.txt", "pyproject.toml", "setup.py", "Pipfile"].iter().any(|f| dir.join(f).exists()) {
        out.extend(python(dir));
    }
    out.sort_by_key(|d| !d.direct);
    out
}

/// Only the names a folder's manifests give its libraries (no versions,
/// no folders): whether a query may name one, before reading more.
pub fn names(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(t) = std::fs::read_to_string(dir.join("Cargo.toml")) {
        for (k, n) in cargo_deps(&t) {
            out.push(k);
            out.push(n.package);
        }
    }
    if let Ok(t) = std::fs::read_to_string(dir.join("package.json"))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
    {
        for table in ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"] {
            if let Some(o) = v[table].as_object() {
                out.extend(o.keys().cloned());
            }
        }
    }
    if let Ok(t) = std::fs::read_to_string(dir.join("go.mod")) {
        out.extend(t.lines().filter_map(|l| {
            let l = l.trim().trim_start_matches("require ").trim();
            (l.contains('.') && l.contains('/') && !l.starts_with("module"))
                .then(|| l.split_whitespace().next().unwrap_or("").to_string())
        }));
    }
    out.extend(python_named(dir));
    out
}

// ---- Rust

fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME").map(PathBuf::from).unwrap_or_else(|| home_dir().join(".cargo"))
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default()
}

/// A crate's source in cargo's registry.
fn crate_dir(name: &str, version: &str) -> Option<PathBuf> {
    let src = cargo_home().join("registry").join("src");
    for index in std::fs::read_dir(src).ok()?.flatten() {
        let d = index.path().join(format!("{name}-{version}"));
        if d.join("Cargo.toml").is_file() {
            return Some(d);
        }
    }
    None
}

/// What a Cargo.toml names: the package each name stands for and the
/// features asked for.
#[derive(Clone)]
struct Named {
    package: String,
    features: Vec<String>,
    default_features: bool,
    /// `workspace = true`: the rest is in the workspace's own Cargo.toml.
    workspace: bool,
}

/// The dependencies of a Cargo.toml.
#[derive(Default)]
struct Deps {
    own: HashMap<String, Named>,
    /// `[workspace.dependencies]`: for the members to name.
    shared: HashMap<String, Named>,
}

/// Every dependency a Cargo.toml names, for itself or for its members.
fn cargo_deps(toml: &str) -> HashMap<String, Named> {
    let Deps { mut own, shared } = manifest(toml);
    for (k, n) in shared {
        own.entry(k).or_insert(n);
    }
    own
}

/// The lines of a TOML file without comments, a list over several lines
/// joined into one.
fn toml_lines(toml: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut open = 0i32;
    for raw in toml.lines() {
        let mut quote = None;
        let mut end = raw.len();
        let mut depth = 0i32;
        for (i, c) in raw.char_indices() {
            match (quote, c) {
                (Some(q), c) if q == c => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '#') => {
                    end = i;
                    break;
                }
                (None, '[') => depth += 1,
                (None, ']') => depth -= 1,
                _ => {}
            }
        }
        let line = raw[..end].trim();
        match out.last_mut().filter(|_| open > 0) {
            Some(last) => {
                last.push(' ');
                last.push_str(line);
            }
            None => out.push(line.to_string()),
        }
        open = (open + depth).max(0);
    }
    out
}

fn manifest(toml: &str) -> Deps {
    fn put(e: &mut Named, key: &str, value: &str) {
        let value = value.trim();
        match key.trim() {
            "package" => e.package = value.trim_matches('"').to_string(),
            "features" => e.features = list(value),
            "default-features" | "default_features" => e.default_features = value != "false",
            "workspace" => e.workspace = value == "true",
            _ => {}
        }
    }
    let mut out = Deps::default();
    let mut section = String::new();
    // [dependencies.name] tables
    let mut table: Option<String> = None;
    for line in toml_lines(toml) {
        if line.starts_with('[') {
            section = line.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            table = ["dependencies.", "dev-dependencies.", "build-dependencies."]
                .iter()
                .find_map(|key| section.find(key).map(|i| section[i + key.len()..].trim_matches('"').to_string()));
        }
        let shared = section.starts_with("workspace.");
        let map = if shared { &mut out.shared } else { &mut out.own };
        let new = |n: &str| Named { package: n.into(), features: Vec::new(), default_features: true, workspace: false };
        if let Some(name) = &table {
            let e = map.entry(name.clone()).or_insert_with(|| new(name));
            if !line.starts_with('[')
                && let Some((k, v)) = line.split_once('=')
            {
                put(e, k, v);
            }
            continue;
        }
        let is_deps = section == "dependencies"
            || section == "dev-dependencies"
            || section == "build-dependencies"
            || section == "workspace.dependencies"
            || (section.starts_with("target.") && section.ends_with("dependencies"));
        if !is_deps {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        // serde.workspace = true, serde.version = "1"
        let (name, key) =
            if k.starts_with('"') { (k, None) } else { k.split_once('.').map_or((k, None), |(n, k)| (n, Some(k))) };
        let name = name.trim().trim_matches('"');
        if name.is_empty() || name.contains(' ') {
            continue;
        }
        if let Some(key) = key {
            put(map.entry(name.to_string()).or_insert_with(|| new(name)), key, v);
            continue;
        }
        let mut n = new(name);
        if let Some(inside) = v.trim().strip_prefix('{') {
            let mut depth = 0;
            let parts = inside.trim_end_matches('}').split(|c| {
                depth += i32::from(c == '[') - i32::from(c == ']');
                c == ',' && depth == 0
            });
            for (k, v) in parts.filter_map(|p| p.split_once('=')) {
                put(&mut n, k, v);
            }
        }
        map.insert(name.to_string(), n);
    }
    out
}

/// `["a", "b"]` as its strings.
fn list(v: &str) -> Vec<String> {
    v.split(['[', ']', ',']).map(|s| s.trim().trim_matches('"').to_string()).filter(|s| !s.is_empty()).collect()
}

/// The versions in a Cargo.lock: name, version, from a registry.
fn cargo_lock(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let (mut name, mut version, mut registry) = (String::new(), String::new(), false);
    let mut flush = |name: &mut String, version: &mut String, registry: &mut bool| {
        if !name.is_empty() && !version.is_empty() && *registry {
            out.push((name.clone(), version.clone()));
        }
        name.clear();
        version.clear();
        *registry = false;
    };
    for line in text.lines() {
        let line = line.trim();
        if line == "[[package]]" {
            flush(&mut name, &mut version, &mut registry);
        } else if let Some(v) = line.strip_prefix("name = ") {
            name = v.trim_matches('"').to_string();
        } else if let Some(v) = line.strip_prefix("version = ") {
            version = v.trim_matches('"').to_string();
        } else if let Some(v) = line.strip_prefix("source = ") {
            registry = v.contains("registry+");
        }
    }
    flush(&mut name, &mut version, &mut registry);
    out
}

/// The highest of versions written like 1.0.154.
fn highest<'a>(vs: impl Iterator<Item = &'a String>) -> Option<&'a String> {
    vs.max_by_key(|v| v.split(['.', '-', '+']).map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>())
}

fn rust(dir: &Path) -> Vec<Dep> {
    let Ok(toml) = std::fs::read_to_string(dir.join("Cargo.toml")) else { return Vec::new() };
    // the lock of a workspace is at its root
    let Some(root) = dir.ancestors().take(4).find(|d| d.join("Cargo.lock").is_file()) else { return Vec::new() };
    let Ok(lock) = std::fs::read_to_string(root.join("Cargo.lock")) else { return Vec::new() };
    let locked = cargo_lock(&lock);
    let Deps { own: mut named, mut shared } = manifest(&toml);
    if root != dir
        && let Ok(t) = std::fs::read_to_string(root.join("Cargo.toml"))
    {
        shared = manifest(&t).shared;
    } else {
        for (k, n) in &shared {
            named.entry(k.clone()).or_insert_with(|| n.clone());
        }
    }
    // what a member takes from its workspace, with what it adds
    for (k, n) in named.iter_mut().filter(|(_, n)| n.workspace) {
        if let Some(of) = shared.get(k) {
            n.package = of.package.clone();
            n.features.extend(of.features.iter().cloned());
            n.default_features = of.default_features;
            n.workspace = false;
        }
    }
    let mut by_name: HashMap<&str, Vec<&String>> = HashMap::new();
    for (n, v) in &locked {
        by_name.entry(n.as_str()).or_default().push(v);
    }
    let mut out = Vec::new();
    for n in named.values() {
        let Some(version) = by_name.get(n.package.as_str()).and_then(|vs| highest(vs.iter().copied())) else {
            continue;
        };
        let dir = crate_dir(&n.package, version);
        let features = dir.as_ref().filter(|_| !n.workspace).map(|_| (n.features.clone(), n.default_features));
        out.push(Dep { eco: "rust", name: n.package.clone(), version: version.clone(), dir, direct: true, features });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// A crate's features, each with what it turns on.
fn crate_features(dir: &Path) -> HashMap<String, Vec<String>> {
    let Ok(t) = std::fs::read_to_string(dir.join("Cargo.toml")) else { return HashMap::new() };
    let mut out = HashMap::new();
    let mut inside = false;
    for l in toml_lines(&t) {
        if l.starts_with('[') {
            inside = l == "[features]";
        } else if inside && let Some((k, v)) = l.split_once('=') {
            out.insert(k.trim().trim_matches('"').to_string(), list(v));
        }
    }
    out
}

// ---- npm

fn npm(dir: &Path) -> Vec<Dep> {
    let Ok(pkg) = std::fs::read_to_string(dir.join("package.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&pkg) else { return Vec::new() };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for table in ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"] {
        let Some(deps) = v[table].as_object() else { continue };
        for name in deps.keys() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let at = dir.join("node_modules").join(name);
            let version = std::fs::read_to_string(at.join("package.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .and_then(|p| p["version"].as_str().map(str::to_string));
            let Some(version) = version else { continue };
            out.push(Dep { eco: "npm", name: name.clone(), version, dir: Some(at), direct: true, features: None });
        }
    }
    out
}

// ---- Go

fn go(dir: &Path) -> Vec<Dep> {
    let Ok(text) = std::fs::read_to_string(dir.join("go.mod")) else { return Vec::new() };
    let cache = std::env::var_os("GOMODCACHE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("GOPATH").map(|p| PathBuf::from(p).join("pkg").join("mod")))
        .unwrap_or_else(|| home_dir().join("go").join("pkg").join("mod"));
    let mut out = Vec::new();
    let mut in_block = false;
    for line in text.lines() {
        let l = line.trim();
        let req = if in_block {
            if l == ")" {
                in_block = false;
                continue;
            }
            l
        } else if l == "require (" {
            in_block = true;
            continue;
        } else if let Some(r) = l.strip_prefix("require ") {
            r
        } else {
            continue;
        };
        let mut parts = req.split_whitespace();
        let (Some(module), Some(version)) = (parts.next(), parts.next()) else { continue };
        let direct = !req.contains("// indirect");
        // the cache writes capitals as !lower
        let escaped: String = module
            .chars()
            .flat_map(|c| if c.is_ascii_uppercase() { vec!['!', c.to_ascii_lowercase()] } else { vec![c] })
            .collect();
        let at = cache.join(format!("{escaped}@{version}"));
        let dir = at.is_dir().then_some(at);
        out.push(Dep {
            eco: "go",
            name: module.to_string(),
            version: version.to_string(),
            dir,
            direct,
            features: None,
        });
    }
    out
}

// ---- Python

fn python(dir: &Path) -> Vec<Dep> {
    let Some(site) = site_packages(dir) else { return Vec::new() };
    let named: HashSet<String> = python_named(dir);
    let mut out = Vec::new();
    for e in std::fs::read_dir(&site).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let Some(stem) = n.strip_suffix(".dist-info") else { continue };
        let Some((name, version)) = stem.rsplit_once('-') else { continue };
        let norm = name.to_lowercase().replace(['-', '.'], "_");
        if !named.contains(&norm) {
            continue;
        }
        // the module's folder: top_level.txt, else the name
        let top = std::fs::read_to_string(e.path().join("top_level.txt"))
            .ok()
            .and_then(|t| t.lines().next().map(|l| l.trim().to_string()))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| norm.clone());
        let module = site.join(&top);
        let file = site.join(format!("{top}.py"));
        let dir = if module.is_dir() { Some(module) } else { file.is_file().then_some(file) };
        out.push(Dep {
            eco: "python",
            name: name.to_string(),
            version: version.to_string(),
            dir,
            direct: true,
            features: None,
        });
    }
    out
}

fn site_packages(dir: &Path) -> Option<PathBuf> {
    for env in [".venv", "venv", "env", ".env"] {
        let base = dir.join(env);
        let win = base.join("Lib").join("site-packages");
        if win.is_dir() {
            return Some(win);
        }
        let lib = base.join("lib");
        for e in std::fs::read_dir(&lib).into_iter().flatten().flatten() {
            let p = e.path().join("site-packages");
            if e.file_name().to_string_lossy().starts_with("python") && p.is_dir() {
                return Some(p);
            }
        }
    }
    None
}

/// The packages a Python project names (requirements.txt, pyproject.toml).
fn python_named(dir: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut add = |s: &str| {
        let name: String =
            s.trim().chars().take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')).collect();
        if !name.is_empty() {
            out.insert(name.to_lowercase().replace(['-', '.'], "_"));
        }
    };
    if let Ok(t) = std::fs::read_to_string(dir.join("requirements.txt")) {
        t.lines().filter(|l| !l.trim_start().starts_with(['#', '-'])).for_each(&mut add);
    }
    if let Ok(t) = std::fs::read_to_string(dir.join("pyproject.toml")) {
        // dependencies = ["requests>=2", ...] and [tool.poetry.dependencies] keys
        let mut in_poetry = false;
        for line in t.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                in_poetry = l.contains("dependencies");
                continue;
            }
            if l.starts_with('"') {
                add(l.trim_matches(|c| c == '"' || c == ','));
            } else if in_poetry && let Some((k, _)) = l.split_once('=') {
                add(k);
            }
        }
        if let (Some(a), Some(b)) =
            (t.find("dependencies = ["), t.find("dependencies = [").and_then(|i| t[i..].find(']').map(|j| i + j)))
        {
            for item in t[a + 16..b].split(',') {
                add(item.trim().trim_matches('"').trim_matches('\''));
            }
        }
    }
    out.remove("python");
    out
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/libs/deps.rs"]
mod tests;

#[cfg(test)]
mod manifests {
    use super::*;

    #[test]
    fn a_manifest_is_read_as_cargo_reads_it() -> std::io::Result<()> {
        let d = tempfile::tempdir()?;
        let root = "[workspace]\nmembers = [\"a\"]\n\n[workspace.dependencies]\nwide = { version = \"1\", features = [\"x\"], default-features=false }\n";
        let member = "[dependencies]\nwide.workspace = true\nother = { version = \"2\", features = [\n  \"net\", # the network\n  \"tls\",\n] }\n\"quoted\" = \"1\"\n\n[dependencies.table]\nversion = \"1\"\nfeatures = [\n  \"one\",\n]\n";
        let lock: String = ["wide", "other", "quoted", "table"]
            .iter()
            .map(|n| format!("[[package]]\nname = \"{n}\"\nversion = \"1.0.0\"\nsource = \"registry+x\"\n\n"))
            .collect();
        std::fs::create_dir(d.path().join("a"))?;
        std::fs::write(d.path().join("Cargo.toml"), root)?;
        std::fs::write(d.path().join("Cargo.lock"), lock)?;
        std::fs::write(d.path().join("a/Cargo.toml"), member)?;
        let names: Vec<String> = rust(&d.path().join("a")).into_iter().map(|d| d.name).collect();
        assert_eq!(names, ["other", "quoted", "table", "wide"]);
        let deps = manifest(member).own;
        assert_eq!(deps["other"].features, ["net", "tls"]);
        assert_eq!(deps["table"].features, ["one"]);
        assert!(deps["wide"].workspace && !manifest(root).shared["wide"].default_features);
        Ok(())
    }

    #[test]
    fn a_feature_turns_on_those_it_names() -> std::io::Result<()> {
        let d = tempfile::tempdir()?;
        std::fs::write(
            d.path().join("Cargo.toml"),
            "[features]\ndefault = [\n    \"std\",\n]\nstd = [\"alloc\", \"dep:thing\"]\nalloc = []\nextra = []\n",
        )?;
        let dep = |defaults| Dep {
            eco: "rust",
            name: "x".into(),
            version: "1.0.0".into(),
            dir: Some(d.path().to_path_buf()),
            direct: true,
            features: Some((Vec::new(), defaults)),
        };
        let on = dep(true).features_on().unwrap();
        assert!(on.contains("std") && on.contains("alloc") && !on.contains("extra"));
        assert!(dep(false).features_on().unwrap().is_empty());
        Ok(())
    }
}
