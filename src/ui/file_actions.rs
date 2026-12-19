//! All Files actions are explicit and stay inside the selected project.
//! Browsing reads only note cards, never the attachment or its original path.
use super::app::{Act, App, Ask, Confirm, Focus, Modal, Section, Then};
use super::data::{FileRow, Ran};
use crate::project::assets::{self, Asset};
use anyhow::{Context, Result, ensure};
use std::{io::Read, ops::Range, path::Path};

const MAX_TEXT: u64 = 1024 * 1024;
const MAX_LINE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    Selector,
    Title,
    Description,
    Tags,
    Destination,
    LineNumber,
    Line(usize),
}

impl Field {
    fn label(self) -> &'static str {
        match self {
            Self::Selector => "Preview selection",
            Self::Title => "Title",
            Self::Description => "Description",
            Self::Tags => "Tags",
            Self::Destination => "Path within the project",
            Self::LineNumber | Self::Line(_) => "Text line",
        }
    }

    fn value(self, asset: &Asset) -> String {
        match self {
            Self::Title => asset.title.clone(),
            Self::Description => asset.description.clone(),
            Self::Tags => asset.tags.join(", "),
            Self::Destination => asset.display_rel.clone(),
            Self::Selector | Self::LineNumber | Self::Line(_) => String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    project: String,
    reference: String,
    before: String,
    expected: Box<Asset>,
    field: Field,
}

impl Edit {
    pub(super) fn literal(&self) -> bool {
        matches!(self.field, Field::Line(_))
    }
}

/// Scope checked and bounded before loading; never opens the original import
/// source, follows links or invokes an application associated with the suffix.
fn editable_line(project: &crate::project::Project, asset: &Asset, line: usize) -> Result<(String, Range<usize>)> {
    ensure!(
        line > 0 && crate::docs::local::editable_text(Path::new(&asset.name)),
        "choose a supported text file and a positive line number"
    );
    let path = assets::checked_relative(&project.dir, &asset.rel)?;
    let (file, metadata) = crate::docs::local::open_regular(&path)?;
    ensure!(metadata.len() <= MAX_TEXT, "line editing is available for UTF-8 files up to 1 MiB");
    let mut text = String::new();
    file.take(MAX_TEXT + 1).read_to_string(&mut text).context("the selected file is not editable UTF-8")?;
    ensure!(
        text.len() as u64 <= MAX_TEXT
            && !text.contains('\0')
            && crate::project::attach::hash(text.as_bytes()) == asset.revision,
        "file changed or is not editable UTF-8; reopen it"
    );
    let mut start = 0;
    for (idx, s) in text.split_inclusive('\n').enumerate() {
        if idx + 1 == line {
            let body = s.strip_suffix('\n').map(|s| s.strip_suffix('\r').unwrap_or(s)).unwrap_or(s);
            ensure!(
                editable_input(body),
                "this line is too long or contains non-displayable characters; use the full-file workflow"
            );
            let end = start + body.len();
            return Ok((text, start..end));
        }
        start += s.len();
    }
    if text.is_empty() && line == 1 {
        return Ok((text, 0..0));
    }
    anyhow::bail!("no such line in this file")
}

fn editable_input(s: &str) -> bool {
    s.len() <= MAX_LINE && s.chars().all(|c| c == '\t' || (!c.is_control() && !matches!(c,'\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')))
}

/// Text read from attachments or their metadata is not terminal control input.
pub(super) fn visible(value: &str, max: usize) -> String {
    value
        .chars()
        .take(max)
        .map(|c| {
            if c.is_control()
                || matches!(c,'\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                c
            }
        })
        .collect()
}

pub(super) fn info(file: &FileRow) -> Vec<String> {
    let mut lines =
        vec![format!("Path: {}", visible(&file.rel, 512)), format!("With note: {}", visible(&file.note, 256))];
    if let Some(r) = &file.reference {
        lines.push(format!("Reference: {r}@{}", file.revision));
    }
    if !file.title.is_empty() {
        lines.push(format!("Title: {}", visible(&file.title, 256)));
    }
    if !file.description.is_empty() {
        lines.push(format!("Description: {}", visible(&file.description, 1500)));
    }
    if !file.tags.is_empty() {
        lines.push(format!("Tags: {}", visible(&file.tags.join(", "), 256)));
    }
    lines.push(crate::docs::local::capabilities(Path::new(&file.rel)).into());
    if file.reference.is_none() {
        lines.push("This card has no usable file reference. Open its note to review it. No file was opened.".into());
    }
    lines
}

impl App {
    pub(super) fn file_key(&mut self, c: char, row: usize) {
        if self.focus != Focus::Main || self.section != Section::Files {
            return;
        }
        if c == 'a' {
            self.ask(Ask::Attach, "Keep a file: its path (or drop the file on the window)", "");
            return;
        }
        if c == 'f' {
            if let Some(p) = self.project.as_ref() {
                self.ask(Ask::FileFind(p.name.clone()), "Find files · name, title, note, tag or description", "");
            }
            return;
        }
        let Some(file) = self.files.get(row).cloned() else { return };
        if c == 'g' {
            self.select_section(Section::Notes);
            self.reveal(&format!("{}.md", file.note));
            return;
        }
        if matches!(c, 'i' | '→') || (c == '\n' && file.reference.is_none()) {
            self.message_scroll = 0;
            self.modal = Some(Modal::Message { title: "File details".into(), lines: info(&file) });
            return;
        }
        let Some(reference) = &file.reference else {
            if matches!(c, 'p' | 'r' | 'm' | 't' | 'e' | 'd' | 'u') {
                self.say("Open the owning note to review this legacy file card.", true);
            }
            return;
        };
        let Some(project) = self.project.as_ref() else { return };
        if c == '\n' {
            self.preview_file(&project.name.clone(), reference, &file.revision, "");
            return;
        }
        let field = match c {
            'p' => Field::Selector,
            'u' if crate::docs::local::editable_text(Path::new(&file.rel)) => Field::LineNumber,
            'u' => {
                self.say("This original is not editable text. Use e, d or t to annotate it.", false);
                return;
            }
            'e' => Field::Title,
            'd' => Field::Description,
            't' => Field::Tags,
            'r' | 'm' => Field::Destination,
            _ => return,
        };
        let before = match field {
            Field::Title => file.title.clone(),
            Field::Description => file.description.clone(),
            Field::Tags => file.tags.join(", "),
            Field::Destination => file.rel.clone(),
            Field::Selector | Field::LineNumber | Field::Line(_) => String::new(),
        };
        let expected = match assets::resolve(project, reference) {
            Ok(asset) if field.value(&asset) == before && asset.revision == file.revision => Box::new(asset),
            _ => {
                self.reload();
                self.say("File changed. Review it again.", true);
                return;
            }
        };
        let prompt = match field {
            Field::LineNumber => "Edit text line · enter the line number (starts at 1)".into(),
            Field::Selector => format!(
                "Preview part · e.g. {}",
                crate::docs::local::selector_example(Path::new(&file.rel)).unwrap_or("leave blank for default")
            ),
            Field::Tags => "Edit file tags (separate with commas; Enter to review)".into(),
            Field::Destination => "Rename or move · new project-relative path".into(),
            _ => format!("Edit file {} · Enter to review", field.label().to_lowercase()),
        };
        let edit = Edit {
            project: project.name.clone(),
            reference: reference.clone(),
            before: before.clone(),
            expected,
            field,
        };
        self.ask(Ask::FileValue(edit), &prompt, &before);
    }

    /// Query only cached metadata within this project. Do not open payloads,
    /// read User files or trigger extraction to populate a picker.
    pub(super) fn find_file(&mut self, project: &str, query: &str) {
        if self.section != Section::Files || self.project.as_ref().is_none_or(|p| p.name != project) {
            return;
        }
        let lower = query.to_lowercase();
        let terms: Vec<_> = lower.split_whitespace().collect();
        let mut n = 0;
        let mut options = Vec::new();
        for f in &self.files {
            let Some(reference) = &f.reference else { continue };
            let meta = format!("{} {} {} {} {} {}", f.rel, f.title, f.note, f.description, f.tags.join(" "), reference)
                .to_lowercase();
            if !terms.iter().all(|t| meta.contains(t)) {
                continue;
            }
            n += 1;
            if options.len() < 8 {
                let title = if f.title.is_empty() { String::new() } else { format!(" · {}", visible(&f.title, 96)) };
                options.push((
                    format!("{}{} · {}", visible(&f.rel, 200), title, visible(&f.note, 96)),
                    Act::SelectFile(project.into(), reference.clone()),
                ));
            }
        }
        if n == 0 {
            self.say("No matching file metadata in this project", false);
            return;
        }
        if n == 1 {
            self.act(options.remove(0).1);
            return;
        }
        let hint = if n > options.len() {
            format!("{} matches; first {} shown. Press Esc and refine with f.", n, options.len())
        } else {
            format!("{n} matching files; choose to select.")
        };
        self.modal = Some(Modal::Choose { title: "Files in this project".into(), lines: vec![hint], options, cur: 0 });
    }

    pub(super) fn select_found_file(&mut self, project: &str, reference: &str) {
        if self.section != Section::Files || self.project.as_ref().is_none_or(|p| p.name != project) {
            return;
        }
        if let Some(row) = self.files.iter().position(|f| f.reference.as_deref() == Some(reference)) {
            self.set_cur(row);
        } else {
            self.say("File is no longer available in this project", true);
        }
    }

    fn selected_file(&self, project: &str, reference: &str) -> bool {
        self.section == Section::Files
            && self.project.as_ref().is_some_and(|p| p.name == project)
            && self.files.get(self.cur()).and_then(|f| f.reference.as_deref()) == Some(reference)
    }

    fn preview_file(&mut self, project: &str, reference: &str, revision: &str, part: &str) {
        if !self.selected_file(project, reference) {
            return;
        }
        if self.jobs.iter().any(|j| j.what == "pg read --attachment…") {
            self.say("A local preview is already running", false);
            return;
        }
        let reference = format!("{reference}@{revision}");
        let part = part.trim().trim_start_matches('#');
        let target = if part.is_empty() { reference.to_string() } else { format!("{reference}#{part}") };
        self.act(Act::Pg {
            args: vec!["read".into(), "--attachment".into(), target],
            project: true,
            then: Then::FilePreview(project.into(), reference),
        });
    }

    pub(super) fn finish_file_preview(&mut self, project: &str, reference: &str, ran: Ran) {
        let (base, pin) = reference.split_once('@').map_or((reference, None), |(r, v)| (r, Some(v)));
        if !self.selected_file(project, base)
            || self.modal.is_some()
            || pin.is_some_and(|v| self.files[self.cur()].revision != v)
        {
            return;
        }
        let mut lines = Vec::new();
        if !ran.ok || !ran.out.lines().any(|s| s.starts_with("Source: ")) {
            lines.push(format!("Source: {reference}"));
        }
        // The CLI applies the same per-command result budget as an agent read.
        lines.extend(ran.out.lines().take(240).map(|l| visible(l, 2048)));
        if ran.out.lines().nth(240).is_some() {
            lines.push("… Choose a smaller part to read the rest.".into());
        }
        self.message_scroll = 0;
        self.modal = Some(Modal::Message {
            title: if ran.ok { "Local file preview" } else { "Preview unavailable" }.into(),
            lines,
        });
    }

    pub(super) fn file_input(&mut self, edit: Edit, text: String) {
        if !self.selected_file(&edit.project, &edit.reference) {
            return;
        }
        if edit.field == Field::Selector {
            self.preview_file(&edit.project, &edit.reference, &edit.expected.revision, &text);
            return;
        }
        if edit.field == Field::LineNumber {
            let Some(line) = text.trim().parse::<usize>().ok().filter(|&n| n > 0) else {
                self.say("Choose a positive line number", true);
                return;
            };
            let Some(project) = self.project.as_ref() else { return };
            match editable_line(project, &edit.expected, line) {
                Ok((content, span)) => {
                    let before = content[span].to_owned();
                    let edit = Edit { before: before.clone(), field: Field::Line(line), ..edit };
                    self.ask(Ask::FileValue(edit), &format!("Edit line {line} · Enter to review"), &before);
                }
                Err(e) => self.say(visible(&e.to_string(), 256), true),
            }
            return;
        }
        if let Field::Line(n) = edit.field {
            if text == edit.before {
                self.say("No change", false);
                return;
            }
            if !editable_input(&text) {
                self.say("Enter one displayable line (at most 4096 bytes)", true);
                return;
            }
            let lines = vec![
                format!("Source: {}@{}#line={n}", edit.reference, edit.expected.revision),
                format!("Before: {}", visible(&edit.before, 120)),
                format!("After: {}", visible(&text, 120)),
                "Only this line changes. The previous revision stays readable. Esc cancels.".into(),
            ];
            self.confirm(Confirm::FileChange(edit, text), "Save revised text?", lines);
            return;
        }
        let trimmed = text.trim();
        if trimmed == edit.before {
            self.say("No change", false);
            return;
        }
        if trimmed.is_empty() && edit.field == Field::Destination {
            self.say("Enter a project-relative destination", true);
            return;
        }
        let lines = vec![
            format!("File: {}", edit.reference),
            format!("{}: {}", edit.field.label(), visible(&edit.before, 256)),
            format!("New: {}", if trimmed.is_empty() { "(clear)".into() } else { visible(trimmed, 256) }),
            if edit.field == Field::Destination {
                "The reference stays the same. Esc cancels."
            } else {
                "Only metadata changes. The original file is preserved. Esc cancels."
            }
            .into(),
        ];
        self.confirm(Confirm::FileChange(edit, trimmed.into()), "Apply file change?", lines);
    }

    pub(super) fn apply_file_input(&mut self, edit: Edit, text: &str) {
        if !self.selected_file(&edit.project, &edit.reference) {
            return;
        }
        let Some(p) = self.project.as_ref() else { return };
        let result = match edit.field {
            Field::Title => assets::annotate_checked(p, &edit.expected, Some(text), None, None),
            Field::Description => assets::annotate_checked(p, &edit.expected, None, Some(text), None),
            Field::Tags => {
                let tags =
                    text.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_string).collect::<Vec<_>>();
                assets::annotate_checked(p, &edit.expected, None, None, Some(&tags))
            }
            Field::Destination => assets::relocate_checked(p, &edit.expected, text),
            Field::Line(n) => (|| -> Result<()> {
                let (mut content, range) = editable_line(p, &edit.expected, n)?;
                ensure!(content[range.clone()] == edit.before && editable_input(text), "line changed; review it again");
                content.replace_range(range, text);
                assets::revise_text(p, &format!("{}@{}", edit.reference, edit.expected.revision), &content)
            })(),
            Field::Selector | Field::LineNumber => Ok(()),
        };
        self.reload();
        if let Some(row) = self.files.iter().position(|f| f.reference.as_ref() == Some(&edit.reference)) {
            self.set_cur(row)
        }
        match result {
            Ok(()) => self.say(format!("{} saved", edit.field.label()), false),
            Err(e) => self.say(visible(&e.to_string(), 256), true),
        }
    }
}
