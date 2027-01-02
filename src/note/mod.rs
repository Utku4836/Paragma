//! A note: one Markdown file with properties on top (the YAML block
//! Obsidian shows as Properties) and a Markdown body.
//!
//! ```text
//! ---
//! id: e45
//! type: error
//! files: [catalog/catalog.go]
//! ---
//! ## Fix
//! Normalise line endings before hashing.
//! ```

mod chunk;
mod props;

pub use chunk::{Chunk, chunks, rule_line};
pub use props::{Props, Value, split as split_props};

/// What a note is; the `type` property says it (not the folder it is in).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Rule,
    Decision,
    Error,
    Project,
    Note,
}

impl Kind {
    pub fn parse(s: &str) -> Kind {
        match s.trim().to_ascii_lowercase().as_str() {
            "rule" | "rules" => Kind::Rule,
            "decision" => Kind::Decision,
            "error" => Kind::Error,
            "project" => Kind::Project,
            _ => Kind::Note,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Rule => "rule",
            Kind::Decision => "decision",
            Kind::Error => "error",
            Kind::Project => "project",
            Kind::Note => "note",
        }
    }

    /// The letter of this kind's ids: r12, d7, e45, p1, n88.
    pub fn id_prefix(self) -> char {
        self.as_str().chars().next().unwrap_or('n')
    }
}

/// Whether a recorded decision can still appear as current evidence.
pub fn decision_is_current(status: Option<&str>, has_replacement: bool) -> bool {
    !has_replacement && !matches!(status, Some("superseded" | "archived" | "stale" | "draft"))
}

#[derive(Clone, Debug, Default)]
pub struct Note {
    pub props: Props,
    pub body: String,
}

impl Note {
    pub fn parse(text: &str) -> Note {
        let text = text.trim_start_matches('\u{feff}');
        let (props, body) = props::split(text);
        // a byte order mark is only ever a file's first bytes: one after
        // the properties is not text either
        Note { props, body: body.trim_start_matches('\u{feff}').to_string() }
    }

    pub fn render(&self) -> String {
        let mut out = self.props.render();
        // text that begins as a properties block does is not one: an empty
        // block before it says so
        if out.is_empty() && props::split(&self.body).1.len() < self.body.len() {
            out.push_str("---\n---\n");
        }
        out.push_str(&self.body);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    pub fn kind(&self) -> Kind {
        Kind::parse(self.props.text("type").unwrap_or("note"))
    }

    pub fn id(&self) -> Option<&str> {
        self.props.text("id")
    }

    /// The text of the "## name" section, without its heading.
    pub fn section(&self, name: &str) -> Option<String> {
        let mut lines = marked(&self.body).skip_while(|(l, plain)| !(*plain && is_heading(l, name)));
        lines.next()?;
        let text: Vec<&str> =
            lines.take_while(|(l, plain)| !(*plain && l.starts_with("## "))).map(|(l, _)| l).collect();
        Some(text.join("\n").trim().to_string())
    }

    /// Borrow the same section before its lines are joined and trimmed.
    /// Start with the original marked pass, without a second existence scan
    /// over an unrelated preface or fenced lookalike.
    pub(crate) fn marked_section(&self, name: &str) -> Option<Vec<(&str, bool)>> {
        let mut lines = marked(&self.body).skip_while(|(l, plain)| !(*plain && is_heading(l, name)));
        lines.next()?;
        Some(lines.take_while(|(l, plain)| !(*plain && l.starts_with("## "))).collect())
    }

    /// Replaces the "## name" section's text, adding the section at the end
    /// when the note has none. A heading in the text that would end the
    /// section goes a level down.
    pub fn set_section(&mut self, name: &str, text: &str) {
        let text = &below(text.trim(), 2);
        let mut out = String::new();
        let mut lines = marked(&self.body).peekable();
        let mut found = false;
        while let Some((l, plain)) = lines.next() {
            if !found && plain && is_heading(l, name) {
                found = true;
                out.push_str(&format!("{l}\n{text}\n")); // the heading as it was written
                while lines.peek().is_some_and(|(l, plain)| !(*plain && l.starts_with("## "))) {
                    lines.next();
                }
                if lines.peek().is_some() {
                    out.push('\n');
                }
            } else {
                out.push_str(l);
                out.push('\n');
            }
        }
        if !found {
            let kept = out.trim_end();
            out = if kept.is_empty() { String::new() } else { format!("{kept}\n\n") };
            out.push_str(&format!("## {name}\n{text}\n"));
        }
        drop(lines);
        self.body = out;
    }

    /// Takes a section out, its heading too (pg undo of one pg added).
    pub fn remove_section(&mut self, name: &str) {
        let mut out: Vec<&str> = Vec::new();
        let mut lines = marked(&self.body).peekable();
        while let Some((l, plain)) = lines.next() {
            if plain && is_heading(l, name) {
                while lines.peek().is_some_and(|(l, plain)| !(*plain && l.starts_with("## "))) {
                    lines.next();
                }
                continue;
            }
            out.push(l);
        }
        while out.last().is_some_and(|l| l.trim().is_empty()) {
            out.pop();
        }
        drop(lines);
        self.body = if out.is_empty() { String::new() } else { format!("{}\n", out.join("\n")) };
    }

    /// The title: the `title` property, else the first heading, else "".
    pub fn title(&self) -> String {
        if let Some(t) = self.props.text("title") {
            return t.to_string();
        }
        marked(&self.body)
            .filter(|(_, plain)| *plain)
            .find_map(|(l, _)| l.strip_prefix("# "))
            .map(|t| t.trim().to_string())
            .unwrap_or_default()
    }
}

/// A fence's mark and length when the line opens (or, bare, closes) a code
/// block: ``` or ~~~, three or more.
fn fence(line: &str) -> Option<(char, usize, bool)> {
    let t = line.trim();
    let mark = t.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = t.chars().take_while(|c| *c == mark).count();
    let rest = &t[n..];
    (n >= 3 && !(mark == '`' && rest.contains('`'))).then_some((mark, n, rest.is_empty()))
}

/// The lines of a text, each with whether it is Markdown: false inside a
/// code block, where `## x` is a shell comment and no heading. A block that
/// is never closed is taken for none, so it hides nothing below it.
pub fn marked(text: &str) -> impl Iterator<Item = (&str, bool)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut plain = vec![true; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        if let Some((mark, n, _)) = fence(lines[i])
            && let Some(len) =
                lines[i + 1..].iter().position(|l| fence(l).is_some_and(|(m, k, bare)| m == mark && k >= n && bare))
        {
            plain[i..=i + 1 + len].fill(false);
            i += len + 2;
            continue;
        }
        i += 1;
    }
    lines.into_iter().zip(plain)
}

/// A text to go under a heading of `level`: its own headings of that level
/// or above made one below it, a code block left open closed.
pub fn below(text: &str, level: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut open: Option<(char, usize)> = None;
    for (line, plain) in marked(text) {
        let depth = line.chars().take_while(|c| *c == '#').count();
        let heading = plain && (1..=level).contains(&depth) && line[depth..].starts_with(' ');
        out.push(if heading { format!("{}{}", "#".repeat(level + 1), &line[depth..]) } else { line.to_string() });
        if plain && let Some((mark, n, _)) = fence(line) {
            open = Some((mark, n));
        }
    }
    if let Some((mark, n)) = open {
        out.push(mark.to_string().repeat(n));
    }
    out.join("\n")
}

fn is_heading(line: &str, name: &str) -> bool {
    line.strip_prefix("## ").is_some_and(|h| h.trim().eq_ignore_ascii_case(name))
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/note/mod.rs"]
mod tests;
