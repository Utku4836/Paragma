//! pg read: print a note, or a piece of the project's code.
//!
//! ```text
//! pg read e45                       a note by id (r3: one rule)
//! pg read physics/collisions        a note by path
//! pg read payments/refund.go#Refund one function, with the notes about it
//! pg read payments/refund.go:40-60  lines of a file
//! ```

use super::{Context, NOT_FOUND, fail};
use crate::code::lang::Lang;
use crate::code::notes::CodeNotes;
use crate::code::{self, CodeIndex};
use crate::index::{Index, NoteRow};
use crate::note::{Note, Value, chunks};
use crate::output::Budget;
use crate::project::{Project, files};
use crate::state::State;
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {
    /// Personal memory (about the user, in every project): the note with this id, or without one the list
    #[arg(long)]
    pub(super) user: bool,
    /// A note id (e45), a rule id (r3), a personal note (p2), a note path, or code: file#Function, file:10-20, file
    #[arg(required_unless_present = "user", default_value = "", hide_default_value = true)]
    target: String,
    /// Explicit local inspection of a PDF, image, audio file or pasted source.
    #[arg(long, conflicts_with = "user")]
    pub(super) attachment: bool,
}

impl Args {
    pub(super) fn owner_file_operation(&self) -> bool {
        self.target.starts_with("file:")
            || self.target.split(['/', '\\']).any(|part| part.eq_ignore_ascii_case(".pg-files"))
    }
    pub(super) fn run_user(self, home: &crate::project::Home, budget: usize) -> Result<()> {
        // no id: the list of what there is to read
        if self.target.is_empty() {
            return super::personal::scoped_list(home, budget, None);
        }
        super::personal::scoped_read(home, budget, self.target)
    }

    pub(super) fn run_attachment(self, cx: &Context) -> Result<()> {
        read_attachment(cx, &self.target)
    }
}

pub fn run(cx: &Context, a: Args) -> Result<()> {
    // a document, kept with a note or anywhere: by its parts
    if let Some(done) = read_document(cx, &a.target)? {
        print!("{done}");
        return Ok(());
    }
    // pages of a PDF: brief.pdf#2, brief.pdf#page=2-4
    if let Some((file, part)) = a.target.split_once('#')
        && std::path::Path::new(file).extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    {
        let pages = part.chars().all(|c| c.is_ascii_digit() || c == '-');
        return match pages {
            true => read_attachment(cx, &format!("{file}#page={part}")),
            false => read_attachment(cx, &a.target),
        };
    }
    // p3 is given to agents as a personal note: that one, not the note of
    // the project that has the same number (pg read project)
    if super::personal::has(&cx.home, &a.target) {
        return super::personal::scoped_read(&cx.home, cx.budget, a.target);
    }
    // a note taken out of the memory, by its path in the archive
    if let Some(p) = &cx.project
        && let Some(text) = super::archive::read(p, &a.target)
    {
        let mut b = Budget::new(cx.budget);
        let path = a.target.trim_end_matches(".md");
        let back = path.trim_start_matches(super::rm::ARCHIVE).trim_start_matches('/');
        b.add(&format!("[archived] {path}\n(taken out, not in force; back with: pg mv {path} {back})"));
        body(&mut b, Note::parse(&text).body.trim(), &a.target, cx.budget);
        print!("{}", b.out);
        return Ok(());
    }
    let looks_like_code = a.target.contains('#') || lines_of(&a.target).is_some() || Lang::of(&a.target).is_some();
    if looks_like_code && let Some(done) = read_code(cx, &a.target)? {
        print!("{done}");
        tail(cx.project.as_ref());
        return Ok(());
    }
    let (project, row) = match locate(cx, &a.target) {
        Ok(found) => found,
        Err(e) => match read_code(cx, &a.target)? {
            Some(done) => {
                print!("{done}");
                return Ok(());
            }
            // a library's item: tree_sitter::Parser::new
            None => {
                match cx.project.as_ref().map(|p| crate::libs::read(&cx.home, &cx.code_dirs(p), &a.target, cx.budget)) {
                    Some(Ok(Some(done))) => {
                        print!("{done}");
                        return Ok(());
                    }
                    _ => return Err(e),
                }
            }
        },
    };
    let file = project.dir.join(&row.path);
    if crate::project::personal::ProjectBoundary::new(&cx.home.root).excludes(&file) {
        return Err(fail(NOT_FOUND, "User memory is local; use the explicit --user scope"));
    }
    let source = files::read_text(&file)?;
    let note = Note::parse(&source);
    let mut b = Budget::new(cx.budget);

    // a rule id: just that rule
    let id = a.target.rsplit(':').next().unwrap_or(&a.target);
    if row.id != id
        && let Some(c) = chunks(&note, &row.path).into_iter().find(|c| c.id == id)
    {
        b.add(&format!("[{id} rule] {}#{}\n{}", row.path.trim_end_matches(".md"), c.heading, c.text));
        if let Ok(index) = Index::open(&project) {
            let links = crate::search::graph::connected(&project, &index, id, crate::search::graph::SHOWN, &[])?;
            if let Some(l) = crate::search::graph::line(&links) {
                b.add(&l);
            }
            print!("{}", b.out);
            shown_in_full(&project, &index, id);
        } else {
            print!("{}", b.out);
        }
        tail(Some(&project));
        return Ok(());
    }
    b.add(&format!(
        "[{} {}] {}",
        if row.id.is_empty() { "-" } else { &row.id },
        row.kind.as_str(),
        row.path.trim_end_matches(".md")
    ));
    let index = Index::open(&project)?;
    crate::output::mark("read: index open");
    let props = index.props_at(&row.path);
    if let Some(w) = crate::code::stale::Staleness::new(&cx.home, &project).check(&props)? {
        b.add(&format!("({w})"));
    }
    // its time: what it replaced, what replaced it and since when
    if let Some(by) = note.props.text("superseded_by") {
        let until = note.props.text("until").map(|u| format!(" on {u}")).unwrap_or_default();
        b.add(&format!("not in force: replaced by {by}{until} (pg read {by})"));
    }
    if let Some(old) = note.props.text("supersedes") {
        b.add(&format!("replaces {old} (pg read {old})"));
    }
    for (k, v) in note.props.iter() {
        if matches!(k.as_str(), "id" | "type" | "title") {
            continue;
        }
        let v = match v {
            Value::Text(s) => s.clone(),
            Value::List(l) => l.join(", "),
            Value::Raw(r) => crate::output::one_line(r.trim(), 120),
        };
        if !v.is_empty() {
            b.add(&format!("{k}: {v}"));
        }
    }
    let opened_in_full = body(&mut b, &note.body, &a.target, cx.budget);
    // a note without an id: by its path, as search names it
    {
        let me = if row.id.is_empty() { row.path.trim_end_matches(".md").to_string() } else { row.id.clone() };
        let links = crate::search::graph::connected(&project, &index, &me, crate::search::graph::SHOWN, &[])?;
        if let Some(l) = crate::search::graph::line(&links) {
            b.add(&l);
        }
    }
    print!("{}", b.out);
    if opened_in_full {
        super::skill::note_opened(&project, &row.path, &source);
    }
    if row.id.is_empty() {
        read_by_path(&project, &row.path);
    } else {
        shown_in_full(&project, &index, &row.id);
    }
    tail(Some(&project));
    Ok(())
}

/// A note without an id (a skill, a free note) read: kept by its path, so
/// pg doctor --usage can say which were never read.
pub fn read_by_path(project: &Project, rel: &str) {
    let Ok(state) = State::open(project) else { return };
    let _ = state.shown_in_full(&[(format!("path:{}", rel.trim_end_matches(".md")), 0)]);
}

/// What the experts add after the answer (cli/perceive.rs).
fn tail(project: Option<&crate::project::Project>) {
    for l in project.map(super::perceive::tail).unwrap_or_default() {
        println!("{l}");
    }
}

/// An explicitly selected local attachment. A project can read files in
/// its own notes or working directory, not a different Paragma data scope.
fn read_attachment(cx: &Context, target: &str) -> Result<()> {
    use std::path::Path;
    let (given, selector) = target.split_once('#').unwrap_or((target, ""));
    if given.starts_with("file:") {
        let project = cx.need_project()?;
        let asset = crate::project::assets::resolve(project, given)?;
        let path = crate::project::assets::verified_path(project, &asset)?;
        let source = format!(
            "{}@{}{}",
            asset.reference,
            asset.revision,
            if selector.is_empty() { String::new() } else { format!("#{selector}") }
        );
        return preview_attachment(cx, &path, selector, Some(&source));
    }
    let requested = Path::new(given);
    let scope = crate::project::personal::ProjectBoundary::new(&cx.home.root);
    let no_home = std::fs::symlink_metadata(&cx.home.root).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let own = cx.project.as_ref().and_then(|p| p.dir.canonicalize().ok());
    let work = cx.cwd.canonicalize().ok().filter(|cwd| {
        cx.project.as_ref().is_none_or(|p| {
            cx.code_dirs(p)
                .iter()
                .any(|linked| Path::new(linked).canonicalize().is_ok_and(|root| cwd.starts_with(root)))
        })
    });
    let in_note = own.as_ref().and_then(|p| p.join(requested).canonicalize().ok()).filter(|file| {
        !scope.excludes(file)
            && own.as_ref().is_some_and(|p| {
                file.strip_prefix(p).is_ok_and(|rel| {
                    rel.components().all(|part| {
                matches!(part, std::path::Component::Normal(name) if !name.to_string_lossy().starts_with('.'))
            })
                })
            })
    });
    let in_work = || {
        work.as_ref().and_then(|d| d.join(requested).canonicalize().ok()).filter(|file| {
            work.as_ref().is_some_and(|d| file.starts_with(d))
                && if no_home { !scope.excludes(file) } else { !scope.excludes_checkout(file) }
        })
    };
    let file = in_note
        .or_else(in_work)
        .ok_or_else(|| fail(NOT_FOUND, "choose an attachment in this project's notes or working directory"))?;
    preview_attachment(cx, &file, selector, None)
}

fn preview_attachment(cx: &Context, file: &std::path::Path, selector: &str, reference: Option<&str>) -> Result<()> {
    // a workbook, a document, a deck: its parts, as by its path
    let office = crate::docs::Kind::of(file).is_some();
    let result = if office { None } else { Some(crate::docs::local::inspect(file, selector)?) };
    let name = preview_text(file.file_name().and_then(|x| x.to_str()).unwrap_or("attachment"), false);
    let label = if name.trim().is_empty() { "attachment" } else { name.trim() };
    let mut b = Budget::new(cx.budget);
    let kind = result.as_ref().map_or("document".into(), |r| r.kind.to_string());
    b.add(&format!("[{label}] {kind} · explicit local preview"));
    if let Some(handle) = reference {
        // what is quoted from here has to name it
        b.must(&format!("Source: {}", preview_text(handle, false)));
    }
    b.add(&format!("File: {} (to look at, not to change)", preview_text(&file.display().to_string(), false)));
    let Some(result) = result else {
        document(&mut b, file, reference.unwrap_or(label), Some(selector).filter(|s| !s.is_empty()))?;
        print!("{}", b.out);
        return Ok(());
    };
    for row in result.text.lines() {
        if !b.add(&preview_text(row, true)) {
            b.add("(cut to the budget; choose a smaller part or raise --budget)");
            break;
        }
    }
    print!("{}", b.out);
    Ok(())
}

fn preview_text(s: &str, tabs: bool) -> String {
    s.chars()
        .map(|c| {
            let formatting = matches!(
                c,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            );
            if c == '\t' && tabs {
                c
            } else if c.is_control() || formatting {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// A workbook, a document or a deck (xlsx, docx, pptx), by its path in the
/// project's notes (where pg write --file keeps it) or on disk: its parts
/// listed, or the part after '#' (a sheet, a range Sheet1!A1:D20, a
/// heading, a slide number). None when the target is no such file.
fn read_document(cx: &Context, target: &str) -> Result<Option<String>> {
    let (path, part) = target.split_once('#').map(|(p, x)| (p, Some(x))).unwrap_or((target, None));
    if crate::docs::Kind::of(std::path::Path::new(path)).is_none() {
        return Ok(None);
    }
    let scope = crate::project::personal::ProjectBoundary::new(&cx.home.root);
    // (an absolute path joined stays itself: in memory only if under it)
    let in_memory = cx
        .project
        .as_ref()
        .map(|p| (p.dir.join(path), p.dir.clone()))
        .filter(|(f, d)| {
            f.starts_with(d)
                && !scope.excludes(f)
                && f.is_file()
                && f.canonicalize().is_ok_and(|f| d.canonicalize().is_ok_and(|d| f.starts_with(&d)))
        })
        .map(|(f, _)| f);
    let outside = in_memory.is_none();
    let file =
        match in_memory.or_else(|| Some(cx.cwd.join(path)).filter(|f| !scope.excludes_checkout(f) && f.is_file())) {
            Some(f) => f,
            None => return Err(fail(NOT_FOUND, format!("no file {path} in the notes or here"))),
        };
    // read from outside memory: remembered (kernel/watch.rs keep_file)
    if outside && let Some(p) = &cx.project {
        let abs = std::path::absolute(&file).unwrap_or_else(|_| file.clone());
        let _ = State::open(p)
            .and_then(|s| s.record(crate::state::journal::Did::ReadFile { file: abs.display().to_string() }));
    }
    let mut b = Budget::new(cx.budget);
    document(&mut b, &file, path, part)?;
    Ok(Some(b.out))
}

/// A workbook, document or deck called `path`: its parts listed, or one.
fn document(b: &mut Budget, file: &std::path::Path, path: &str, part: Option<&str>) -> Result<()> {
    match part {
        Some(which) => {
            let p = crate::docs::part(file, which).map_err(|e| fail(NOT_FOUND, e.to_string()))?;
            b.add(&format!("[{path}#{}]", p.name));
            for line in p.text.lines() {
                if !b.add(line) {
                    b.add("(cut to the budget: a smaller part, or --budget)");
                    break;
                }
            }
        }
        None => {
            let parts = crate::docs::parts(file).map_err(|e| fail(NOT_FOUND, e.to_string()))?;
            let what = match crate::docs::Kind::of(file) {
                Some(crate::docs::Kind::Xlsx) => "sheets",
                Some(crate::docs::Kind::Docx) => "sections",
                _ => "slides",
            };
            b.add(&format!("[{path}] {} {what} (one: pg read {path}#<name or number>)", parts.len()));
            for (i, p) in parts.iter().enumerate() {
                let first = p.text.lines().find(|l| !l.trim().is_empty() && !l.starts_with("|---")).unwrap_or("");
                b.add(&format!("{}. {}  {}", i + 1, p.name, crate::output::one_line(first, 80)));
            }
        }
    }
    Ok(())
}

/// Later searches in this conversation show it as one line, while it does
/// not change.
/// Read right after a search that showed it: it answered that question
/// (search/mod.rs weigh_picks).
fn shown_in_full(project: &Project, index: &Index, id: &str) {
    let version = index.versions([id]).ok().and_then(|v| v.get(id).copied());
    let Ok(state) = State::open(project) else { return };
    let _ = state.shown_in_full(&[(id.to_string(), version.unwrap_or(0))]);
    if let Some((query, ids)) = state.last_find(PICK_WITHIN)
        && ids.iter().any(|x| x == id)
    {
        let _ = state.record(crate::state::journal::Did::Picked { query: query.clone(), id: id.to_string() });
    }
}

/// A note's text, whole when it fits; else as much as does, then where the
/// rest is. Whether it was whole.
fn body(b: &mut Budget, text: &str, target: &str, budget: usize) -> bool {
    if b.add(text.trim()) {
        return true;
    }
    let mut n = 0;
    for l in text.lines() {
        if !b.add(l) {
            // a line longer than what is left: its start, not nothing
            if n == 0 {
                b.add_start(l);
            }
            break;
        }
        n += 1;
    }
    b.out.push_str(&format!(
        "... more below line {n}: pg read {} --budget {}\n",
        crate::output::word(target),
        budget * 2
    ));
    false
}

/// A read this soon after a search is about it.
const PICK_WITHIN: i64 = 600;

/// The note a target names: "e45", "shop:e45", "physics/collisions" or
/// "shop/physics/collisions".
pub fn locate(cx: &Context, target: &str) -> Result<(Project, NoteRow)> {
    let (proj_name, rest) = match target.split_once(':') {
        Some((p, r)) if cx.home.project(p).is_some() => (Some(p.to_string()), r.to_string()),
        _ => (None, target.to_string()),
    };
    let mut candidates: Vec<(Project, String)> = Vec::new();
    match (&proj_name, &cx.project) {
        (Some(p), _) => candidates.push((cx.home.project(p).expect("checked above"), rest.clone())),
        (None, _) => {
            // the current project first (as mv and rm look), then
            // "shop/physics/collisions" in project shop
            if let Some(p) = &cx.project {
                candidates.push((p.clone(), rest.clone()));
            }
            if let Some((first, inner)) = rest.split_once('/')
                && let Some(p) = cx.home.project(first)
            {
                candidates.push((p, inner.to_string()));
            }
            if cx.project.is_none() {
                for p in cx.home.projects() {
                    candidates.push((p, rest.clone()));
                }
            }
        }
    }
    let own = candidates.first().cloned();
    for (p, r) in candidates {
        let index = Index::open(&p)?;
        let path = if r.ends_with(".md") { r.clone() } else { format!("{r}.md") };
        let row = match index.note_by_path(&path)? {
            Some(row) => Some(row),
            None => index.note_by_ref(&r)?,
        };
        if let Some(row) = row {
            return Ok((p, row));
        }
    }
    // `--help` names the pages of a PDF: a file, not a note
    let file = target.split('#').next().unwrap_or(target);
    if std::path::Path::new(file).extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
        return Err(fail(NOT_FOUND, format!("no note {target:?}; a PDF's pages: pg read --attachment '{target}'")));
    }
    let hint = own.and_then(|(p, r)| super::archive::elsewhere(&p, &r));
    let hint = hint.unwrap_or_else(|| "pg ls lists notes, pg find searches them".into());
    Err(fail(NOT_FOUND, format!("no note {target:?} ({hint})")))
}

/// "file:40-60" -> ("file", 40, 60); "file:40" -> ("file", 40, 40).
fn lines_of(target: &str) -> Option<(&str, usize, usize)> {
    let (file, range) = target.rsplit_once(':')?;
    let (a, b) = range.split_once('-').unwrap_or((range, range));
    let (a, b) = (a.trim().parse::<usize>().ok()?, b.trim().parse::<usize>().ok()?);
    (a >= 1 && b >= a).then_some((file, a, b))
}

/// Prints code: a symbol (with the notes about it), some lines, or a whole
/// file, within the budget. None when the target is not code of the project.
fn read_code(cx: &Context, target: &str) -> Result<Option<String>> {
    let Some(project) = &cx.project else { return Ok(None) };
    let Some(code) = code::notes::open(&cx.home, project)? else { return Ok(None) };
    let (file, symbol, range) = match (target.split_once('#'), lines_of(target)) {
        (Some((f, s)), _) => (f, Some(s), None),
        (None, Some((f, a, b))) => (f, None, Some((a, b))),
        (None, None) => (target, None, None),
    };
    let Some((folder, path)) = code.file(file)? else {
        // a function, method or type by its name: where it is, what calls it
        // and tests it
        if symbol.is_none() && range.is_none() && !target.contains(['/', '\\']) {
            return read_named(cx, &code, target);
        }
        return Ok(None);
    };
    let shown = code.display(&folder, &path);
    let mut b = Budget::new(cx.budget);
    let mut after: Vec<String> = Vec::new();
    let (from, to) = match (symbol, range) {
        (Some(name), _) => {
            let symbols = code.symbols_of(&folder, &path)?;
            let Some(s) =
                symbols.iter().find(|s| s.qualified == name).or_else(|| symbols.iter().find(|s| s.name == name))
            else {
                let names: Vec<&str> = symbols.iter().map(|s| s.qualified.as_str()).take(12).collect();
                return Err(fail(NOT_FOUND, format!("no {name:?} in {shown} (it has: {})", names.join(", "))));
            };
            b.add(&format!("[{shown}#{} {} {}-{}]", s.qualified, s.kind, s.start, s.end));
            let notes = CodeNotes::load(&Index::open(project)?)?;
            for n in notes.about(&path, Some(&s.qualified)) {
                b.add(&format!("note {} {}: {}", n.id, n.kind.as_str(), crate::output::one_line(&n.text, 100)));
            }
            // what calls it and tests it, said after its code
            if let Ok(r) = crate::code::ripple::of_symbol(&code, s) {
                after = crate::code::ripple::show(&code, &r, 4)
                    .into_iter()
                    .skip(1)
                    .map(|l| l.trim_start().to_string())
                    .collect();
            }
            (s.start, s.end)
        }
        (None, Some(r)) => {
            b.add(&format!("[{shown}:{}-{}]", r.0, r.1));
            r
        }
        (None, None) => {
            b.add(&format!("[{shown}]"));
            (1, usize::MAX)
        }
    };
    print_lines(&code, &folder, &path, (from, to), &mut b, cx.budget, &shown)?;
    for l in &after {
        b.add(l);
    }
    Ok(Some(b.out))
}

/// The code's symbols with this name (a few, each as file#Symbol), or None.
fn read_named(cx: &Context, code: &CodeIndex, name: &str) -> Result<Option<String>> {
    let found: Vec<crate::code::Sym> = code.named(name)?.into_iter().filter(|s| s.kind != "section").collect();
    if found.is_empty() {
        return Ok(None);
    }
    let mut out = String::new();
    if found.len() > 1 {
        out.push_str(&format!(
            "{} named {name}:
",
            crate::output::count(found.len() as i64, "symbol")
        ));
    }
    for s in found.iter().take(3) {
        let at = format!("{}#{}", code.display(&s.folder, &s.path), s.qualified);
        if let Some(done) = read_code(cx, &at)? {
            out.push_str(&done);
        }
    }
    if found.len() > 3 {
        out.push_str(&format!(
            "+{} more: pg ls --code
",
            found.len() - 3
        ));
    }
    Ok(Some(out))
}

fn print_lines(
    code: &CodeIndex,
    folder: &str,
    path: &str,
    (from, to): (usize, usize),
    b: &mut Budget,
    budget: usize,
    shown: &str,
) -> Result<()> {
    let dir = code.folders.iter().find(|f| f.key == folder).map(|f| f.dir.clone()).unwrap_or_default();
    let file = dir.join(path);
    if code.excludes_source(&file) {
        return Err(fail(NOT_FOUND, "not a checkout source; use project memory commands for Paragma data"));
    }
    let text = files::read_text(&file)?;
    let lines: Vec<&str> = text.lines().collect();
    let to = to.min(lines.len());
    for (i, l) in lines.iter().enumerate().take(to).skip(from.saturating_sub(1)) {
        if !b.add(&format!("{:>4}  {l}", i + 1)) {
            b.out.push_str(&format!("... more: pg read {shown}:{}-{to} --budget {}\n", i + 1, budget * 2));
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod attachment_tests {
    use super::preview_text;

    #[test]
    fn labels_stay_on_one_line_and_source_indentation_is_preserved() {
        assert_eq!(preview_text("Café\tpreview\nJuly.pdf", false), "Café preview July.pdf");
        assert_eq!(preview_text("\tA heading\u{2029}paragraph", true), "\tA heading paragraph");
        assert_eq!(preview_text("Önbellek örneği.rs", false), "Önbellek örneği.rs");
    }
}
