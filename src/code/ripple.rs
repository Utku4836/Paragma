//! What a change reaches: for each function, method or type whose shape
//! changed since the last commit (its signature, its name, or it is gone),
//! the code that calls it, which of those the same change updated, and the
//! tests that reach it. Read by `pg read <function>` and `pg ls --changed`, and said by itself in `pg run`,
//! the hooks after an edit, and `pg finish`.
//!
//! Calls are known by name, so a caller is "sure" when its file uses the
//! name through the module it is defined in (an import naming it, the same
//! file or package), else a guess ("by name only"), said apart. A method
//! with a common name (push, get, add) is a guess only where its file
//! reaches it: elsewhere `x.push()` is most likely another type's, counted
//! and not listed. Code that names it outside any function (a call at the
//! top of a file, a callback passed by name) is found by reading the files.

use super::lang::Lang;
use super::{CodeIndex, Sym, git, parse};
use anyhow::Result;
use regex::Regex;
use std::cell::OnceCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::LazyLock;

/// How a symbol changed.
#[derive(Clone, Debug, PartialEq)]
pub enum How {
    /// Its definition line is another: parameters, return, generics.
    Signature {
        was: String,
        now: String,
    },
    Renamed {
        to: String,
    },
    /// Same declaration and name in another file of this Git checkout.
    Moved {
        path: String,
        line: usize,
    },
    Removed,
    /// Only its body: what calls it still fits, its tests should run.
    Body,
    /// A shader struct, a GraphQL or Protobuf type, a SQL table: its fields
    /// (names as they were and are now). Code in other languages that fills
    /// or reads it knows it only by its name and its fields' names.
    Fields {
        removed: Vec<String>,
        added: Vec<String>,
    },
}

/// A caller of a changed symbol.
#[derive(Clone, Debug)]
pub struct Caller {
    pub sym: Sym,
    /// The same change touched it.
    pub updated: bool,
    /// Its file reaches the symbol through its module; else only by name.
    pub sure: bool,
}

#[derive(Clone, Debug)]
pub struct Ripple {
    pub folder: String,
    pub path: String,
    pub name: String,
    pub qualified: String,
    pub line: usize,
    pub how: How,
    pub callers: Vec<Caller>,
    pub tests: Vec<Sym>,
    /// Schemas: other code that names the type or a field it lost, as
    /// file and line (all "possible").
    pub users: Vec<(String, String, usize)>,
    /// A Rust item that is not `pub`: only its own module (this file and
    /// the modules under it) can call it.
    pub private: bool,
    /// Calls by a common method name from files that do not reach it:
    /// another type's most likely, not listed.
    pub common: usize,
    /// Lines that name it outside the functions found calling it (a call
    /// at a file's top level, a callback passed by name, an import of a
    /// name now gone): file and line, and whether the file reaches it.
    pub named: Vec<(String, String, usize, bool)>,
}

impl Ripple {
    /// Callers the change left as they were: where it may break.
    pub fn not_updated(&self) -> Vec<&Caller> {
        self.callers.iter().filter(|c| !c.updated).collect()
    }

    /// Whether what calls it may now be wrong.
    pub fn breaks(&self) -> bool {
        match self.how {
            How::Body => false,
            How::Moved { ref path, .. }
                if matches!(Lang::of(path), Some(Lang::Go | Lang::Java | Lang::Kotlin))
                    && path.rsplit_once('/').map(|x| x.0) == self.path.rsplit_once('/').map(|x| x.0) =>
            {
                false
            }
            How::Fields { .. } => !self.users.is_empty(),
            _ => self.callers.iter().any(|c| !c.updated) || !self.named.is_empty(),
        }
    }
}

/// Method names many types have: a call of one says nothing of which.
const COMMON: &[&str] = &[
    "push",
    "pop",
    "get",
    "set",
    "add",
    "remove",
    "delete",
    "insert",
    "len",
    "size",
    "length",
    "map",
    "filter",
    "find",
    "contains",
    "has",
    "clear",
    "run",
    "start",
    "stop",
    "close",
    "open",
    "read",
    "write",
    "send",
    "update",
    "new",
    "init",
    "from",
    "into",
    "clone",
    "to_string",
    "toString",
    "equals",
    "eq",
    "next",
    "apply",
    "call",
    "then",
    "join",
    "split",
    "parse",
    "format",
    "load",
    "save",
    "reset",
    "emit",
    "on",
    "off",
    "handle",
    "execute",
    "process",
    "render",
    "build",
    "create",
    "append",
    "extend",
    "keys",
    "values",
    "entries",
    "forEach",
    "reduce",
    "some",
    "every",
    "slice",
    "splice",
    "concat",
    "includes",
    "indexOf",
    "replace",
    "trim",
    "is_empty",
    "unwrap",
    "iter",
    "default",
    "fmt",
    "drop",
    "hash",
    "cmp",
    "lock",
    "wait",
    "flush",
    "Write",
    "Read",
    "log",
    "info",
    "warn",
    "error",
    "debug",
    "test",
    "value",
    "count",
    "first",
    "last",
    "sort",
    "reverse",
    "copy",
    "connect",
    "listen",
    "dispatch",
];

/// Changes from which every symbol's calls are read once, instead of asked
/// for name by name.
const MANY: usize = 12;

/// A code file: its folder's key and its path.
type File = (String, String);

/// What one code file is asked for again and again.
struct Source {
    text: String,
    /// Every word in it, as a number.
    words: HashSet<u64>,
    /// Its lines that import something, one under another.
    imports: String,
    /// Where each of its symbols stands: name, first and last line. Read
    /// when first asked for.
    symbols: OnceCell<Vec<(String, usize, usize)>>,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_id(word: &str) -> u64 {
    let mut h = DefaultHasher::new();
    word.hash(&mut h);
    h.finish()
}

impl Source {
    fn new(text: String) -> Source {
        let words = text.split(|c| !is_word(c)).filter(|w| !w.is_empty()).map(word_id).collect();
        let imports: Vec<&str> = text
            .lines()
            .map(str::trim_start)
            .filter(|l| {
                l.starts_with("use ") || l.starts_with("import ") || l.starts_with("from ") || l.contains("require(")
            })
            .collect();
        let imports = imports.join("\n");
        Source { words, imports, symbols: OnceCell::new(), text }
    }

    /// Whether `name` stands in it as a word.
    fn names(&self, name: &str) -> bool {
        if name.chars().all(is_word) { self.words.contains(&word_id(name)) } else { word_in(&self.text, name) }
    }

    fn symbols(&self, path: &str) -> &[(String, usize, usize)] {
        self.symbols.get_or_init(|| {
            let all = Lang::of(path).map(|l| parse::symbols(l, &self.text)).unwrap_or_default();
            all.into_iter().map(|s| (s.qualified, s.start, s.end)).collect()
        })
    }
}

/// The code files and the calls in them, for one look at all the changes:
/// with many names changed, each file is read and parsed once.
struct Sources<'a> {
    code: &'a CodeIndex,
    files: Rc<[File]>,
    read: HashMap<File, Option<Rc<Source>>>,
    /// None: few names, each asked for.
    calls: Option<Calls>,
}

/// Every symbol, and by a called name (in small letters, as the index
/// compares them) the ones that call it.
struct Calls {
    all: Vec<Sym>,
    by: HashMap<String, Vec<usize>>,
}

impl<'a> Sources<'a> {
    /// `names`: how many changed symbols are looked at.
    fn new(code: &'a CodeIndex, names: usize) -> Sources<'a> {
        let files = code.files().unwrap_or_default().into_iter().map(|(folder, path, _)| (folder, path)).collect();
        let calls = (names >= MANY).then(|| code.all_symbols().ok()).flatten().map(|all| {
            let mut by: HashMap<String, Vec<usize>> = HashMap::new();
            for (i, s) in all.iter().enumerate() {
                for called in &s.calls {
                    let at = by.entry(called.to_ascii_lowercase()).or_default();
                    if at.last() != Some(&i) {
                        at.push(i);
                    }
                }
            }
            Calls { all, by }
        });
        Sources { code, files, read: HashMap::new(), calls }
    }

    fn get(&mut self, file: &File) -> Option<Rc<Source>> {
        if let Some(s) = self.read.get(file) {
            return s.clone();
        }
        let folder = self.code.folders.iter().find(|f| f.key == file.0);
        let text = folder.and_then(|f| self.code.read_source(&f.dir.join(&file.1)).ok());
        let source = text.map(|t| Rc::new(Source::new(t)));
        self.read.insert(file.clone(), source.clone());
        source
    }

    fn callers(&self, name: &str) -> Result<Vec<Sym>> {
        let Some(Calls { all, by }) = &self.calls else { return self.code.callers(name) };
        let found = by.get(&name.to_ascii_lowercase());
        Ok(found.into_iter().flatten().map(|i| all[*i].clone()).collect())
    }
}

/// Whether `name` stands as a word in `text` (not "pushNotification" for push).
fn word_in(text: &str, name: &str) -> bool {
    let ok = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
    text.match_indices(name)
        .any(|(i, _)| ok(text[..i].chars().next_back()) && ok(text[i + name.len()..].chars().next()))
}

/// Kinds whose shape callers depend on.
fn shaped(kind: &str) -> bool {
    matches!(
        kind,
        "function"
            | "method"
            | "struct"
            | "class"
            | "interface"
            | "trait"
            | "enum"
            | "type"
            | "const"
            | "table"
            | "view"
    )
}

fn norm(sig: &str) -> String {
    sig.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches(['{', ':', ';']).trim().to_string()
}

/// What callers depend on in a signature. A Rust constant's value is not
/// part of it: its first line, kept as the signature, holds both.
fn shape(lang: Lang, s: &parse::Symbol) -> String {
    let sig = norm(&s.signature);
    match sig.split_once(" = ") {
        Some((typed, _)) if lang == Lang::Rust && s.kind == "const" => typed.to_string(),
        _ => sig,
    }
}

/// The changes since the last commit that reach other code, in every code
/// folder; `only`: just these files (folder key, path).
pub fn of_changes(code: &CodeIndex, only: Option<&[(String, String)]>) -> Result<Vec<Ripple>> {
    let mut out = Vec::new();
    let mut changed_lines: HashMap<(String, String), Vec<(usize, usize)>> = HashMap::new();
    let mut files: Vec<(String, std::path::PathBuf, String)> = Vec::new();
    for f in &code.folders {
        for (path, ranges) in code.changed(f) {
            changed_lines
                .insert((f.key.clone(), path.clone()), ranges.clone().unwrap_or_else(|| vec![(1, usize::MAX)]));
            files.push((f.key.clone(), f.dir.clone(), path));
        }
    }
    // Only newly introduced symbols can be destinations. A pre-existing
    // namesake, or two helpers with the same body, is not proof of a move.
    // Parse each revision once, then resolve unique pairs across files.
    #[derive(Default)]
    struct Pair {
        gone: Vec<usize>,
        added: Vec<(String, String, usize)>,
    }
    let mut pairs = HashMap::<_, Pair>::new();
    for (folder, dir, path) in &files {
        let Some(lang) = Lang::of(path) else { continue };
        let head = git::at_head(dir, path).unwrap_or_default();
        let now = code.read_source(&dir.join(path)).unwrap_or_default();
        let before = parse::for_diff(lang, &head);
        let after = parse::for_diff(lang, &now);
        let key = |s: &parse::Symbol| (folder.as_str(), family(lang), s.kind, s.body_hash);
        let mut declarations = HashMap::new();
        for a in after.iter().filter(|s| shaped(s.kind)) {
            declarations.entry((&a.qualified, a.kind)).or_insert_with(Vec::new).push(a);
        }
        // Consume each declaration at most once. Match unchanged
        // overloads first, then same-signature edits, then shape edits.
        let mut pending = Vec::new();
        for b in before.iter().filter(|s| shaped(s.kind)) {
            let group = declarations.entry((&b.qualified, b.kind)).or_default();
            if let Some(i) = group.iter().position(|a| a.body_hash == b.body_hash && a.signature == b.signature) {
                group.swap_remove(i);
            } else {
                pending.push(b);
            }
        }
        let mut matched = Vec::new();
        for b in pending {
            let group = declarations.get_mut(&(&b.qualified, b.kind)).unwrap();
            let same = group.iter().position(|a| a.signature == b.signature).map(|i| group.swap_remove(i));
            matched.push((b, same));
        }
        for (b, same) in matched {
            let current = same.or_else(|| declarations.get_mut(&(&b.qualified, b.kind))?.pop());
            let schema = schema_kind(lang, path, b);
            let how = match current {
                Some(a) if schema.is_some() && a.body_hash != b.body_hash => {
                    let f = schema.unwrap_or(lang);
                    let was = fields(f, &head, b);
                    let now = fields(f, &now, a);
                    let removed: Vec<String> = was.iter().filter(|x| !now.contains(x)).cloned().collect();
                    let added: Vec<String> = now.iter().filter(|x| !was.contains(x)).cloned().collect();
                    if removed.is_empty() && added.is_empty() { How::Body } else { How::Fields { removed, added } }
                }
                Some(a) if shape(lang, a) != shape(lang, b) => {
                    How::Signature { was: norm(&b.signature), now: norm(&a.signature) }
                }
                Some(a) if a.body_hash != b.body_hash => How::Body,
                Some(_) => continue,
                None => {
                    pairs.entry(key(b)).or_default().gone.push(out.len());
                    How::Removed
                }
            };
            let line = current.map(|a| a.start).unwrap_or(b.start);
            out.push(Ripple {
                folder: folder.clone(),
                path: path.clone(),
                name: b.name.clone(),
                qualified: b.qualified.clone(),
                line,
                how,
                callers: Vec::new(),
                tests: Vec::new(),
                users: Vec::new(),
                common: 0,
                named: Vec::new(),
                private: rust_private(lang, &before, &b.qualified, &b.signature),
            });
        }
        for a in declarations.into_values().flatten() {
            pairs.entry(key(a)).or_default().added.push((path.clone(), a.qualified.clone(), a.start));
        }
    }
    for pair in pairs.values() {
        if let ([i], [(path, to, line)]) = (&pair.gone[..], &pair.added[..]) {
            let r = &mut out[*i];
            if path == &r.path {
                r.line = *line;
                r.how = How::Renamed { to: to.clone() };
            } else if to == &r.qualified {
                r.how = How::Moved { path: path.clone(), line: *line };
            }
        }
    }
    if let Some(only) = only {
        out.retain(|r| only.iter().any(|(folder, path)| *folder == r.folder && *path == r.path));
    }
    let mut sources = Sources::new(code, out.len());
    for r in &mut out {
        fill(&mut sources, r, &changed_lines)?;
        if let How::Fields { removed, .. } = &r.how {
            r.users = users(&mut sources, r, removed, &changed_lines);
        }
        if matches!(r.how, How::Signature { .. } | How::Renamed { .. } | How::Removed) {
            r.named = named_at(&mut sources, r, &changed_lines);
        }
    }
    // what breaks first, then what only needs its tests run
    out.sort_by_key(|r| (!r.breaks(), matches!(r.how, How::Body)));
    Ok(out)
}

/// What reaches one symbol as it is now (`pg read Refund`).
pub fn of_symbol(code: &CodeIndex, s: &Sym) -> Result<Ripple> {
    let private = match Lang::of(&s.path) {
        Some(lang @ Lang::Rust) => {
            let text = code
                .folders
                .iter()
                .find(|f| f.key == s.folder)
                .and_then(|f| code.read_source(&f.dir.join(&s.path)).ok())
                .unwrap_or_default();
            rust_private(lang, &parse::symbols(lang, &text), &s.qualified, &s.signature)
        }
        _ => false,
    };
    let mut r = Ripple {
        folder: s.folder.clone(),
        path: s.path.clone(),
        name: s.name.clone(),
        qualified: s.qualified.clone(),
        line: s.start,
        how: How::Body,
        callers: Vec::new(),
        tests: Vec::new(),
        users: Vec::new(),
        common: 0,
        named: Vec::new(),
        private,
    };
    let mut lines = HashMap::new();
    for f in &code.folders {
        for (path, ranges) in code.changed(f) {
            lines.insert((f.key.clone(), path), ranges.unwrap_or_else(|| vec![(1, usize::MAX)]));
        }
    }
    let mut sources = Sources::new(code, 1);
    fill(&mut sources, &mut r, &lines)?;
    r.named = named_at(&mut sources, &r, &lines);
    Ok(r)
}

/// Whether a Rust item is not `pub` and so not callable from other modules:
/// not a method of a trait or of a trait's impl, which have no `pub` of
/// their own.
fn rust_private(lang: Lang, syms: &[parse::Symbol], qualified: &str, signature: &str) -> bool {
    if lang != Lang::Rust || signature.trim_start().starts_with("pub") {
        return false;
    }
    match qualified.rsplit_once('.') {
        None => true,
        // "Page<'_>.matching"; a trait impl's is "Money Display.fmt"
        Some((owner, _)) => !owner.contains(' ') && !syms.iter().any(|t| t.kind == "trait" && t.qualified == owner),
    }
}

/// The language of a type's fields, when it is a schema: a shader struct
/// (also one kept in a TypeScript string), a GraphQL or Protobuf type, a
/// SQL table.
fn schema_kind(lang: Lang, path: &str, s: &parse::Symbol) -> Option<Lang> {
    if !matches!(s.kind, "struct" | "type" | "class" | "interface" | "enum")
        && !s.kind.contains("table")
        && !s.kind.contains("message")
    {
        return None;
    }
    match lang {
        Lang::Wgsl | Lang::Glsl | Lang::Hlsl | Lang::GraphQl | Lang::Proto | Lang::Sql => Some(lang),
        // a struct of a shader in a string: SEA_SHADER.Uniforms
        Lang::TypeScript | Lang::JavaScript if s.qualified.contains('.') && path_has_shader(path, s) => {
            Some(Lang::Wgsl)
        }
        _ => None,
    }
}

fn path_has_shader(_path: &str, s: &parse::Symbol) -> bool {
    s.signature.trim_start().starts_with("struct ")
}

static FIELD_COLON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:@\w+(?:\([^)]*\))?\s*)*([A-Za-z_]\w*)\s*[:(]").expect("regex"));
static FIELD_C: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:\w+\s+)*[\w<>]+\s+([A-Za-z_]\w*)\s*(?:\[[^\]]*\])?\s*(?::\s*\w+)?\s*;").expect("regex")
});
static FIELD_PROTO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:repeated\s+|optional\s+|required\s+)?[\w.<>, ]+\s+([A-Za-z_]\w*)\s*=\s*\d+").expect("regex")
});
static FIELD_SQL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*"?([A-Za-z_]\w*)"?\s+[A-Za-z]"#).expect("regex"));

/// The field names of a type, from its lines in `src`.
fn fields(lang: Lang, src: &str, s: &parse::Symbol) -> Vec<String> {
    let lines: Vec<&str> = src.lines().collect();
    let body = lines.iter().skip(s.start).take(s.end.saturating_sub(s.start).saturating_sub(1).max(1));
    let mut out = Vec::new();
    for l in body {
        let l = l.split("//").next().unwrap_or(l).split("--").next().unwrap_or(l);
        let name = match lang {
            Lang::Wgsl | Lang::GraphQl => FIELD_COLON.captures(l).map(|c| c[1].to_string()),
            Lang::Glsl | Lang::Hlsl => FIELD_C.captures(l).map(|c| c[1].to_string()),
            Lang::Proto => FIELD_PROTO.captures(l).map(|c| c[1].to_string()),
            Lang::Sql => FIELD_SQL.captures(l).map(|c| c[1].to_string()).filter(|n| {
                !matches!(
                    n.to_uppercase().as_str(),
                    "PRIMARY" | "FOREIGN" | "CONSTRAINT" | "UNIQUE" | "CHECK" | "KEY" | "INDEX"
                )
            }),
            _ => None,
        };
        if let Some(n) = name
            && !out.contains(&n)
        {
            out.push(n);
        }
    }
    out
}

/// Other code that names a schema type or a field it lost: the code that
/// fills a shader's buffer, a query's resolver, a table's queries. By name
/// only: possible.
fn users(
    sources: &mut Sources,
    r: &Ripple,
    removed: &[String],
    changed: &HashMap<(String, String), Vec<(usize, usize)>>,
) -> Vec<(String, String, usize)> {
    let mut words: Vec<String> = vec![r.name.clone()];
    for f in removed {
        words.push(f.clone());
        // created_at in SQL is createdAt in code
        let camel: String = f
            .split('_')
            .enumerate()
            .map(|(i, p)| {
                let mut chars = p.chars();
                match chars.next() {
                    Some(c) if i > 0 => c.to_uppercase().collect::<String>() + chars.as_str(),
                    _ => p.to_string(),
                }
            })
            .collect();
        if camel != *f {
            words.push(camel);
        }
    }
    let pattern = format!(r"\b(?:{})\b", words.iter().map(|w| regex::escape(w)).collect::<Vec<_>>().join("|"));
    let Ok(re) = Regex::new(&pattern) else { return Vec::new() };
    let mut out = Vec::new();
    for file in sources.files.clone().iter() {
        if file.0 == r.folder && file.1 == r.path {
            continue;
        }
        let Some(source) = sources.get(file) else { continue };
        let (folder, path) = file.clone();
        if let Some((n, _)) = source.text.lines().enumerate().find(|(_, l)| re.is_match(l)) {
            let line = n + 1;
            let touched = changed
                .get(&(folder.clone(), path.clone()))
                .is_some_and(|rs| rs.iter().any(|(a, b)| *a <= line && line <= *b));
            if !touched {
                out.push((folder, path, line));
            }
        }
        if out.len() >= 8 {
            break;
        }
    }
    out
}

/// Whether a file reaches the symbol through its module: the same file; in
/// Go and Java the same folder (one package, no import); a call through its
/// package or module (pricing.WithTax, tax::with_tax); an import naming it
/// or its module, as a word.
fn file_reaches(r: &Ripple, folder: &str, path: &str, source: Option<&Source>) -> bool {
    let definer_stem = r.path.rsplit('/').next().unwrap_or(&r.path).split('.').next().unwrap_or("");
    let definer_dir = r.path.rsplit_once('/').map(|p| p.0).unwrap_or("");
    let package_dir = [".go", ".java", ".kt"].iter().any(|e| r.path.ends_with(e));
    let same_place = folder == r.folder
        && (path == r.path || (package_dir && path.rsplit_once('/').map(|p| p.0).unwrap_or("") == definer_dir));
    if same_place {
        return true;
    }
    let Some(source) = source else { return false };
    let package = definer_dir.rsplit('/').next().unwrap_or("");
    let qualified_call = source.names(&r.name)
        && [package, definer_stem].iter().filter(|q| !q.is_empty()).any(|q| {
            source.text.contains(&format!("{q}.{}", r.name)) || source.text.contains(&format!("{q}::{}", r.name))
        });
    qualified_call
        || word_in(&source.imports, &r.name)
        || (!definer_stem.is_empty() && word_in(&source.imports, definer_stem))
}

/// Lines that name the symbol outside the functions found calling it: a
/// call at a file's top level, a callback passed by name (`items.map(format)`,
/// `on("click", refund)`), `new Refund` where the parser saw none; a name now
/// gone also in an import. Comments and its own definition are not; a
/// common method name only in files that reach it.
fn named_at(
    sources: &mut Sources,
    r: &Ripple,
    changed: &HashMap<(String, String), Vec<(usize, usize)>>,
) -> Vec<(String, String, usize, bool)> {
    let gone = matches!(r.how, How::Renamed { .. } | How::Removed);
    // a constant is used by its name alone, anywhere in a line
    let constant = r.name.chars().any(char::is_uppercase) && !r.name.chars().any(char::is_lowercase);
    let mut out = Vec::new();
    let lang_of_def = Lang::of(&r.path);
    for file in sources.files.clone().iter() {
        let (folder, path) = (&file.0, &file.1);
        // only code that can call it: the same language family
        if Lang::of(path).map(family) != lang_of_def.map(family) {
            continue;
        }
        let Some(source) = sources.get(file) else { continue };
        if !source.names(&r.name) {
            continue;
        }
        let reaches = file_reaches(r, folder, path, Some(&source));
        if r.private && !(*folder == r.folder && reaches) {
            continue;
        }
        if !reaches && COMMON.contains(&r.name.as_str()) {
            continue;
        }
        // the functions already said (callers), and the definition itself
        let inside: Vec<(usize, usize)> = r
            .callers
            .iter()
            .filter(|c| c.sym.folder == *folder && c.sym.path == *path)
            .map(|c| (c.sym.start, c.sym.end))
            .collect();
        let own = (*folder == r.folder && *path == r.path)
            .then(|| source.symbols(path))
            .and_then(|all| all.iter().find(|s| s.0 == r.qualified).map(|s| (s.1, s.2)));
        let touched = |n: usize| changed.get(file).is_some_and(|rs| rs.iter().any(|(a, b)| *a <= n && n <= *b));
        for (i, l) in source.text.lines().enumerate() {
            let n = i + 1;
            let t = l.trim_start();
            if t.starts_with("//")
                || t.starts_with('#')
                || t.starts_with("/*")
                || t.starts_with('*')
                || t.starts_with("--")
            {
                continue;
            }
            if inside.iter().any(|(a, b)| *a <= n && n <= *b) || own.is_some_and(|(a, b)| a <= n && n <= b) {
                continue;
            }
            // as a call or a value: name( name) name, name; new Name; not
            // inside a word, not after a field access of another name only
            if !named_as_code(l, &r.name, gone || constant)
                || (gone && lang_of_def == Some(Lang::Rust) && only_a_field(l, r))
            {
                continue;
            }
            // a line the same change touched was looked at already
            if touched(n) {
                continue;
            }
            out.push((folder.clone(), path.clone(), n, reaches));
            if out.len() >= 8 {
                return out;
            }
        }
    }
    out
}

/// Languages that call each other's names: JS and TS, C and C++, the JVM ones.
fn family(l: Lang) -> u8 {
    match l {
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx | Lang::Vue | Lang::Svelte => 1,
        Lang::C | Lang::Cpp => 2,
        Lang::Java | Lang::Kotlin => 3,
        _ => l as u8 + 16,
    }
}

/// Whether a line uses `name` as code: called (`name(`, `name::<`), made
/// (`new name`), passed as a value (`(name)`, `, name)`, `= name;`), or for
/// a name now gone, any use as a word outside a string.
fn named_as_code(line: &str, name: &str, gone: bool) -> bool {
    let b = line.as_bytes();
    let ok_before = |i: usize| i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
    for (i, _) in line.match_indices(name) {
        let end = i + name.len();
        if !ok_before(i) || line[end..].starts_with(|c: char| c.is_alphanumeric() || c == '_') {
            continue;
        }
        // inside a string: quotes before it on the line are odd
        let quotes = line[..i].chars().filter(|c| matches!(c, '"' | '\'' | '`')).count();
        if quotes % 2 == 1 {
            continue;
        }
        if gone {
            return true;
        }
        let after = line[end..].trim_start();
        let before = line[..i].trim_end();
        let called = after.starts_with('(') || after.starts_with("::<") || before.ends_with("new");
        let value = (before.ends_with('(') || before.ends_with(',') || before.ends_with('='))
            && (after.starts_with(')') || after.starts_with(',') || after.starts_with(';') || after.is_empty());
        if called || value {
            return true;
        }
    }
    false
}

/// Whether every use of the name on a Rust line is a field's (`x.recent`
/// with no call, `recent: 3`) or a local's (`let recent`): fields and
/// functions have names of their own in Rust. For a method, a bare word is
/// not it either: it is called on something or named through its type.
fn only_a_field(line: &str, r: &Ripple) -> bool {
    let method = r.qualified.contains('.') && !r.name.starts_with(char::is_uppercase);
    let word = |c: char| c.is_alphanumeric() || c == '_';
    !line.match_indices(&r.name).any(|(i, _)| {
        let (before, after) = (&line[..i], &line[i + r.name.len()..]);
        if before.ends_with(word) || after.starts_with(word) {
            return false;
        }
        let (before, after) = (before.trim_end(), after.trim_start());
        let called = after.starts_with('(') || after.starts_with("::");
        let through = before.ends_with("::");
        if before.ends_with('.') && !before.ends_with("..") {
            return called;
        }
        let named =
            (after.starts_with(':') && !after.starts_with("::")) || before.ends_with("let") || before.ends_with("mut");
        through || called || (!method && !named)
    })
}

/// The callers and tests of a changed symbol.
fn fill(sources: &mut Sources, r: &mut Ripple, changed: &HashMap<(String, String), Vec<(usize, usize)>>) -> Result<()> {
    let itself = |s: &Sym| {
        s.folder == r.folder
            && s.qualified == r.qualified
            && (s.path == r.path || matches!(&r.how, How::Moved { path, .. } if *path == s.path))
    };
    let definer_stem = r.path.rsplit('/').next().unwrap_or(&r.path).split('.').next().unwrap_or("").to_string();
    let definer_dir = r.path.rsplit_once('/').map(|p| p.0.to_string()).unwrap_or_default();
    // a Rust item that is not pub: its module and the ones under it (the
    // folder of a mod.rs, lib.rs or main.rs; the folder named as a file)
    let under = if definer_stem == "mod" || definer_stem == "lib" || definer_stem == "main" {
        definer_dir.clone()
    } else {
        r.path.rsplit_once('.').map(|p| p.0.to_string()).unwrap_or_default()
    };
    let reaches = |s: &Sym| {
        !r.private
            || (s.folder == r.folder
                && (s.path == r.path || under.is_empty() || s.path.starts_with(&format!("{under}/"))))
    };
    // a method is called by its own name: Refund, but also cart.Refund()
    for s in sources.callers(&r.name)?.into_iter().filter(|s| !itself(s) && reaches(s)) {
        let updated = changed
            .get(&(s.folder.clone(), s.path.clone()))
            .is_some_and(|ranges| ranges.iter().any(|(a, b)| *a <= s.end && *b >= s.start));
        let source = sources.get(&(s.folder.clone(), s.path.clone()));
        let sure = file_reaches(r, &s.folder, &s.path, source.as_deref());
        // x.push() in a file that does not reach this push: another type's
        if !sure && COMMON.contains(&r.name.as_str()) {
            r.common += 1;
            continue;
        }
        r.callers.push(Caller { sym: s, updated, sure });
    }
    r.callers.sort_by_key(|c| (c.updated, !c.sure, c.sym.path.clone()));
    // tests that call it, or call what calls it
    let mut tests: Vec<Sym> = r.callers.iter().map(|c| c.sym.clone()).filter(is_test).collect();
    for c in r.callers.iter().filter(|c| !is_test(&c.sym)).take(20) {
        for t in sources.callers(&c.sym.name)?.into_iter().filter(is_test) {
            tests.push(t);
        }
    }
    let mut seen = std::collections::HashSet::new();
    tests.retain(|t| seen.insert((t.folder.clone(), t.path.clone(), t.qualified.clone())));
    r.tests = tests;
    Ok(())
}

/// A test function, by the conventions of its language and file.
pub fn is_test(s: &Sym) -> bool {
    let p = s.path.to_lowercase();
    let in_test_file = p.starts_with("tests/")
        || p.contains("/tests/")
        || p.contains("/test/")
        || p.starts_with("test/")
        || p.ends_with("_test.go")
        || p.contains(".test.")
        || p.contains(".spec.")
        || p.rsplit('/').next().is_some_and(|f| f.starts_with("test_"));
    let named = s.name.starts_with("test") || s.name.starts_with("Test") || s.qualified.starts_with("tests.");
    (in_test_file || named) && matches!(s.kind.as_str(), "function" | "method")
}

/// For people and agents: what changed and where it reaches.
pub fn show(code: &CodeIndex, r: &Ripple, max_callers: usize) -> Vec<String> {
    let at = format!("{}:{}", code.display(&r.folder, &r.path), r.line);
    let mut out = vec![match &r.how {
        How::Signature { .. } => format!("{} ({at}): signature changed", r.qualified),
        How::Renamed { to } => format!("{} ({at}): renamed to {to}", r.qualified),
        How::Moved { path, line } => {
            format!("{} ({at}): moved to {}:{line}", r.qualified, code.display(&r.folder, path))
        }
        How::Removed => format!("{} ({at}): removed", r.qualified),
        How::Body => format!("{} ({at})", r.qualified),
        How::Fields { .. } => format!("{} ({at}): its fields changed", r.qualified),
    }];
    if let How::Fields { removed, added } = &r.how {
        if !removed.is_empty() {
            out.push(format!("  gone or renamed: {}", removed.join(", ")));
        }
        if !added.is_empty() {
            out.push(format!("  new: {}", added.join(", ")));
        }
        if !r.users.is_empty() {
            let at: Vec<String> = r.users.iter().map(|(f, p, l)| format!("{}:{l}", code.display(f, p))).collect();
            out.push(format!("  code that names it or its old fields (possible): {}", at.join(", ")));
        }
    }
    if let How::Signature { was, now } = &r.how {
        out.push(format!("  was: {}", crate::output::one_line(was, 300)));
        out.push(format!("  now: {}", crate::output::one_line(now, 300)));
    }
    let name =
        |c: &Caller| format!("{}#{} (line {})", code.display(&c.sym.folder, &c.sym.path), c.sym.qualified, c.sym.start);
    let list = |v: Vec<&Caller>| {
        let more = v.len().saturating_sub(max_callers);
        let mut s = v.iter().take(max_callers).map(|c| name(c)).collect::<Vec<_>>().join(", ");
        if more > 0 {
            s.push_str(&format!(" (+{more})"));
        }
        s
    };
    // sure callers, and apart the guesses (the name alone matched)
    let lines = |label: &str, v: Vec<&Caller>, out: &mut Vec<String>| {
        let (sure, guess): (Vec<&Caller>, Vec<&Caller>) = v.into_iter().partition(|c| c.sure);
        if !sure.is_empty() {
            out.push(format!("  {label}: {}", list(sure)));
        }
        if !guess.is_empty() {
            out.push(format!("  {label}, by name only (maybe another's): {}", list(guess)));
        }
    };
    let (left, done): (Vec<&Caller>, Vec<&Caller>) = r.callers.iter().partition(|c| !c.updated);
    match r.how {
        How::Fields { .. } => {}
        How::Body => lines("called by", r.callers.iter().collect(), &mut out),
        _ => {
            lines("not updated", left, &mut out);
            lines("updated", done, &mut out);
            if r.callers.is_empty() && r.named.is_empty() {
                out.push("  nothing here calls it".into());
            }
        }
    }
    if !r.named.is_empty() {
        let at = |sure: bool| -> Vec<String> {
            r.named.iter().filter(|n| n.3 == sure).map(|(f, p, l, _)| format!("{}:{l}", code.display(f, p))).collect()
        };
        let (sure, guess) = (at(true), at(false));
        if !sure.is_empty() {
            out.push(format!("  named outside a function (a top-level call, a callback): {}", sure.join(", ")));
        }
        if !guess.is_empty() {
            out.push(format!("  named outside a function, by name only: {}", guess.join(", ")));
        }
    }
    if r.common > 0 {
        out.push(format!(
            "  ({} of `{}` in files that do not reach it left out: another type's most likely)",
            crate::output::count(r.common as i64, "call"),
            r.name
        ));
    }
    if !r.tests.is_empty() {
        let more = r.tests.len().saturating_sub(max_callers);
        let names: Vec<String> = r
            .tests
            .iter()
            .take(max_callers)
            .map(|t| format!("{}#{}", code.display(&t.folder, &t.path), t.qualified))
            .collect();
        out.push(format!(
            "  tests: {}{}",
            names.join(", "),
            if more > 0 { format!(" (+{more})") } else { String::new() }
        ));
    }
    out
}

/// One line for what a change leaves broken, for pg run, hooks and finish.
pub fn warning(code: &CodeIndex, r: &Ripple) -> Option<String> {
    if !r.breaks() {
        return None;
    }
    let what = match &r.how {
        How::Signature { .. } => "its signature changed",
        How::Renamed { .. } => "it was renamed",
        How::Moved { .. } => "it moved to another file",
        How::Removed => "it was removed",
        How::Body => return None,
        How::Fields { removed, .. } => {
            let at: Vec<String> =
                r.users.iter().take(3).map(|(f, p, l)| format!("{}:{l}", code.display(f, p))).collect();
            let lost =
                if removed.is_empty() { String::new() } else { format!(" (gone or renamed: {})", removed.join(", ")) };
            return Some(format!(
                "{}: its fields changed{lost}; code that may fill or read it: {} (pg read {})",
                r.qualified,
                at.join(", "),
                r.name
            ));
        }
    };
    // the sure ones; the guesses apart, so a guess does not read as a break
    let left = r.not_updated();
    let mut sure: Vec<String> = left
        .iter()
        .filter(|c| c.sure)
        .map(|c| format!("{}:{}", code.display(&c.sym.folder, &c.sym.path), c.sym.start))
        .collect();
    sure.extend(r.named.iter().filter(|n| n.3).map(|(f, p, l, _)| format!("{}:{l}", code.display(f, p))));
    let mut guess: Vec<String> = left
        .iter()
        .filter(|c| !c.sure)
        .map(|c| format!("{}:{}", code.display(&c.sym.folder, &c.sym.path), c.sym.start))
        .collect();
    guess.extend(r.named.iter().filter(|n| !n.3).map(|(f, p, l, _)| format!("{}:{l}", code.display(f, p))));
    let few = |v: &[String]| {
        let more = v.len().saturating_sub(3);
        format!(
            "{}{}",
            v.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
            if more > 0 { format!(" +{more}") } else { String::new() }
        )
    };
    let said = match (sure.is_empty(), guess.is_empty()) {
        (false, true) => format!("not updated: {}", few(&sure)),
        (false, false) => format!("not updated: {}; by name only: {}", few(&sure), few(&guess)),
        (true, _) => format!("maybe not updated (by name only, maybe another's): {}", few(&guess)),
    };
    Some(format!("{}: {what}; {said} (pg read {})", r.qualified, r.name))
}

#[cfg(test)]
#[path = "../../bench/lsp_references.rs"]
mod lsp_references;
