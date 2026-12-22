//! A single workspace for browsing, reading and editing. The library is
//! virtualized: only the viewport is formatted, even for flat archives.
use super::*;
use crate::ui::app::{Split, index};
use crate::ui::data::TreeRow;
use ratatui::layout::Margin;

fn library_line(app: &App, i: usize) -> Line<'static> {
    let row = &app.tree[i];
    let mut spans = vec![Span::raw("  ".repeat(row.depth))];
    if row.folder {
        let marker = if app.expanded.contains(&row.rel) { mark::FOLDER_OPEN } else { mark::FOLDER };
        spans.push(Span::styled(format!("{marker} "), theme::accent()));
        spans.push(Span::styled(row.title.clone(), theme::text().add_modifier(Modifier::BOLD)));
        spans.push(Span::styled(format!("  {}", row.count), theme::faint()));
    } else {
        let tag = row.tag.split_whitespace().next().filter(|tag| *tag != "-").unwrap_or("");
        let draft = app.tabs.iter().chain(app.open.iter()).any(|tab| {
            tab.ed.dirty && tab.rel == row.rel && app.project.as_ref().is_some_and(|p| p.name == tab.project)
        });
        let glyph = if draft {
            "● "
        } else if i == app.cur() {
            "  "
        } else {
            "· "
        };
        spans.push(Span::styled(glyph, if draft { theme::warn() } else { theme::accent() }));
        spans.push(Span::styled(row.title.clone(), theme::text()));
        if !tag.is_empty() {
            spans.push(Span::styled(format!("  {tag}"), theme::faint()));
        }
    }
    if row.conflict {
        spans.push(Span::styled("  ! two computers", theme::bad()));
    } else if row.unsent {
        spans.push(Span::styled(format!("  {}", mark::UNSENT), theme::warn()));
    }
    Line::from(spans)
}

pub(super) fn workspace(f: &mut Frame, app: &mut App, area: Rect) {
    if app.project.is_none() {
        return no_project(f, area, "Notes");
    }
    let writing = app.open.is_some();
    // On narrow terminals Enter and → still open a full-width note.
    let single = area.width < 58 || (writing && (area.width < 94 || app.hide_library));
    let pane = if single {
        if !writing {
            return library(f, app, area);
        }
        area
    } else {
        let pct = app.notes_split.clamp(20, 80);
        let min_content = if writing { 56 } else { 33 };
        let w = (u32::from(area.width) * u32::from(pct) / 100) as u16;
        let w = w.clamp(22, area.width - min_content);
        let rail = Rect { width: w, ..area };
        let pane = Rect { x: area.x + w, width: area.width - w, ..area };
        split_edge(app, Split::Notes, area, pane.x);
        library(f, app, rail);
        pane
    };
    if writing {
        draw_editor(f, app, pane);
    } else {
        preview(f, app, pane);
    }
}

fn library(f: &mut Frame, app: &mut App, area: Rect) {
    let mut inner = area;
    if app.open.is_none() && area.width < f.area().width {
        let b = Block::default().borders(Borders::RIGHT).border_style(theme::border(false));
        inner = b.inner(area);
        f.render_widget(b, area);
    } else {
        inner.width = inner.width.saturating_sub(1);
    }
    if inner.height >= 5 {
        let p = app.project_name().unwrap_or_default();
        let count = app.catalog.notes.len();
        let line = Line::from(vec![
            Span::styled(" ◆  ", theme::accent()),
            Span::styled(p, theme::heading()),
            Span::styled(format!("   {}", crate::output::count(count as i64, "note")), theme::dim()),
        ]);
        f.render_widget(cut_line(line, inner.width as usize), Rect { height: 1, ..inner });
        let mut x = inner.x;
        let right = inner.right();
        button(f, app, &mut x, inner.y + 1, right, "+ New", "notebook-new");
        button(f, app, &mut x, inner.y + 1, right, "Search", "search");
        button(f, app, &mut x, inner.y + 1, right, "Folder", "notebook-folder");
        f.render_widget(
            Span::styled("─".repeat(inner.width as usize), theme::border(false)),
            Rect { y: inner.y + 2, height: 1, ..inner },
        );
        inner.y += 3;
        inner.height -= 3;
    }
    if inner.height >= 9 {
        let k = index(Section::Notes);
        inner.height -= 1;
        let page = if app.tree.is_empty() {
            "Empty library".into()
        } else {
            format!("{} / {}", app.cur[k] + 1, app.tree.len())
        };
        let note = Line::from(vec![
            Span::styled(format!(" {page}"), theme::dim()),
            Span::styled("   ^K Quick open", theme::accent()),
        ]);
        f.render_widget(note, Rect { y: inner.bottom(), height: 1, ..inner });
    }
    draw_window(f, app, inner, Section::Notes, app.tree.len(), "No notes yet. Press n to write one.", library_line);
}

fn preview(f: &mut Frame, app: &mut App, area: Rect) {
    let mut inner = area.inner(Margin { horizontal: 2, vertical: 0 });
    if inner.height == 0 || inner.width < 2 {
        return;
    }
    let Some(row) = app.tree.get(app.cur()).cloned() else {
        let body = vec![
            Line::from(""),
            Line::from(Span::styled("Start a note", theme::heading())),
            Line::from(""),
            Line::from(keys(&[("n", "New note"), ("N", "New folder")])),
            Line::from(Span::styled("Use a path like ideas/roadmap to group notes.", theme::dim())),
        ];
        f.render_widget(Paragraph::new(body).wrap(Wrap { trim: false }), inner);
        return;
    };
    if row.rel != app.preview_of {
        app.preview_scroll = 0;
        app.preview_of = row.rel.clone();
        app.preview = None;
    }
    let mut x = inner.x;
    if inner.height >= 5 {
        let path = row.rel.trim_end_matches(".md");
        let action = if row.folder {
            "Open / close"
        } else if row.conflict {
            "Resolve"
        } else {
            "Edit"
        };
        button(f, app, &mut x, inner.y, inner.right(), action, "notebook-open");
        if !row.folder && !row.conflict {
            button(f, app, &mut x, inner.y, inner.right(), "Read", "notebook-read");
            button(f, app, &mut x, inner.y, inner.right(), "Attach", "notebook-attach");
        }
        if inner.right().saturating_sub(x) > 8 {
            let w = inner.right() - x;
            f.render_widget(
                Line::from(Span::styled(ellipsis(path, w as usize), theme::dim())).right_aligned(),
                Rect { x, y: inner.y, width: w, height: 1 },
            );
        }
        inner.y += 2;
        inner.height -= 2;
    }
    let width = inner.width - 1;
    if app.preview.as_ref().is_none_or(|page| page.width != width) {
        app.preview = Some(prepare(app, &row, width));
    }
    if inner.height >= 4 && !row.folder {
        let words = app.preview.as_ref().map(|page| page.words).unwrap_or_default();
        let mut spans = vec![Span::styled(crate::output::count(words as i64, "word"), theme::dim())];
        if let Some(links) = app.catalog.connections(&row.rel) {
            spans.push(Span::styled(
                format!("    l  Links {}  ·  Backlinks {}", links.to.len(), links.from.len()),
                theme::accent(),
            ));
        }
        inner.height -= 1;
        let footer = Rect { y: inner.bottom(), height: 1, ..inner };
        f.render_widget(Line::from(spans), footer);
        if app.catalog.connections(&row.rel).is_some() {
            app.hits.push((footer, Hit::Button("notebook-links".into())));
        }
    }
    if let Some(page) = &app.preview {
        page.paint(f, inner, &mut app.preview_scroll);
    }
    app.hits.push((inner, Hit::Preview));
}

fn prepare(app: &App, row: &TreeRow, width: u16) -> markdown::Page {
    let mut lines = vec![Line::from(vec![
        Span::styled(row.title.clone(), theme::heading()),
        Span::styled(
            if row.tag == "- note" { String::new() } else { format!("   {}", row.tag.trim_start_matches("- ")) },
            theme::dim(),
        ),
    ])];
    if row.folder {
        lines.push(Line::from(Span::styled(
            format!("{}  ·  Enter to toggle  ·  n to write here", crate::output::count(row.count as i64, "note")),
            theme::dim(),
        )));
        lines.push(Line::from(""));
        if let Some(items) = app.catalog.folders.get(&row.rel) {
            for (title, id) in items {
                lines.push(Line::from(vec![
                    Span::styled("·  ", theme::accent()),
                    Span::styled(title.clone(), theme::text()),
                    Span::styled(if id == "-" { String::new() } else { format!("   {id}") }, theme::faint()),
                ]));
            }
        }
        return markdown::Page::new(width, "", lines);
    }
    let Some(p) = app.project.as_ref() else { return markdown::Page::new(width, "", lines) };
    let Ok(text) = crate::project::files::read_text(&p.dir.join(&row.rel)) else {
        lines.push(Line::from(Span::styled("Could not read this note. F5 to refresh.", theme::bad())));
        return markdown::Page::new(width, "", lines);
    };
    let note = crate::note::Note::parse(&text);
    if row.conflict {
        lines.push(Line::from(Span::styled("Two computers edited this note. Enter to resolve.", theme::bad())));
    }
    if let Some(d) = note.props.text("due") {
        let when = crate::project::items::days_left(d).map(crate::project::items::when).unwrap_or_default();
        lines.push(Line::from(Span::styled(format!("Due {d}  {when}"), theme::warn())));
    }
    if let Some(d) = note.props.text("description") {
        lines.push(Line::from(Span::styled(d.to_string(), theme::dim())));
    }
    let tags = note.props.list("tags");
    if !tags.is_empty() {
        lines.push(Line::from(Span::styled(format!("#{}", tags.join("   #")), theme::accent())));
    }
    lines.push(Line::from(""));
    let draft = app.tabs.iter().find(|tab| tab.rel == row.rel && tab.project == p.name && tab.ed.dirty);
    let body = if let Some(tab) = draft {
        lines.push(Line::from(Span::styled("● Unsaved draft", theme::warn())));
        tab.ed.text()
    } else {
        note.body
    };
    lines.extend(markdown::render(&body));
    if let Some(links) = app.catalog.connections(&row.rel) {
        for (label, paths) in [("Linked from", &links.from), ("Links to", &links.to)] {
            if paths.is_empty() {
                continue;
            }
            lines.push(Line::from(""));
            let mut badges = vec![Span::styled(format!("{label}   "), theme::dim())];
            for path in paths.iter().take(12) {
                badges.push(Span::styled(format!("{path}   "), theme::link()));
            }
            lines.push(Line::from(badges));
        }
    }
    markdown::Page::new(width, &body, lines)
}
