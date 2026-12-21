//! Drawing the interface: text navigation, a compact page header, project
//! or User content, and the relevant keyboard shortcuts.
//! Each frame also keeps where things are, for the mouse (`App::hits`).

use super::app::{App, Focus, FoldOf, Hit, HomeRow, Modal, PlanRow, SECTIONS, Section, SyncRow, SyncView};
use super::data::{AgentState, SetupRow};
use super::markdown;
use super::theme::{self, mark};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};

mod notebook;

/// The spinner of work going on in the background.
const SPIN: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hits.clear();
    if !matches!(app.modal, Some(Modal::Message { .. })) {
        app.message_scroll = 0;
    }
    let area = f.area();
    app.split_areas.clear();
    app.split_edges.clear();
    theme::set_section(super::app::index(app.section));
    // the sections as tabs across the top, the keys at the bottom; what a
    // section shows between them, the whole width
    let header = area.height.saturating_sub(1).min(2);
    let bottom = u16::from(area.height >= 4);
    let tabs = Rect { height: header, ..area };
    let main = Rect { y: tabs.bottom(), height: area.height - header - bottom, ..area };
    let footer = Rect { y: main.bottom(), height: bottom, ..area };
    draw_section_tabs(f, app, tabs);
    let main = if main.height >= 8 && main.width >= 26 {
        draw_page_header(f, app, Rect { height: 1, ..main });
        Rect { y: main.y + 2, height: main.height - 2, ..main }
    } else {
        main
    };
    // work going on: a band at the top, moving while it runs
    let main = if app.jobs.is_empty() || main.height < 6 {
        main
    } else {
        draw_working(f, app, Rect { height: 1, ..main });
        Rect { y: main.y + 1, height: main.height - 1, ..main }
    };
    // the notes open: their tabs above what is shown
    let main = if app.tab_order.is_empty() || main.height < 4 || app.section == Section::User {
        main
    } else {
        draw_tabs(f, app, Rect { height: 1, ..main });
        Rect { y: main.y + 1, height: main.height - 1, ..main }
    };
    if let Some(open) = &app.open {
        if app.section == Section::Notes && app.project.as_ref().is_some_and(|p| p.name == open.project) {
            notebook::workspace(f, app, main);
        } else {
            draw_editor(f, app, main);
        }
    } else {
        match app.section {
            Section::Home => draw_home(f, app, main),
            Section::Projects => draw_projects(f, app, main),
            Section::Notes => notebook::workspace(f, app, main),
            Section::Plan => draw_plan(f, app, main),
            Section::Files => draw_files(f, app, main),
            Section::Agents => draw_agents(f, app, main),
            Section::Activity => draw_activity(f, app, main),
            Section::Sync => draw_sync(f, app, main),
            Section::Setup => draw_setup(f, app, main),
            Section::User => draw_user(f, app, main),
        }
    }
    draw_footer(f, app, footer);
    // the panes' edges: found before the rows under them
    let edges = app.split_edges.clone();
    // lit under the mouse and while dragged: it can be taken hold of
    for (which, r) in &edges {
        let held = app.resizing.is_some_and(|(w, _)| w == *which);
        let under = app.modal.is_none() && app.hover.is_some_and(|(x, y)| r.contains((x, y).into()));
        if held || under {
            f.buffer_mut().set_style(*r, theme::accent());
        }
    }
    app.hits.extend(edges.into_iter().map(|(w, r)| (r, Hit::Split(w))));
    if app.modal.is_some() {
        // A modal owns the whole input layer; never activate a control behind it.
        app.hits.clear();
        draw_modal(f, app, area);
    }
}

/// The first frame, drawn before the project's data is read: the banner.
pub fn opening(f: &mut Frame) {
    let area = f.area();
    let art = banner();
    let w = art.first().map(|l| l.width() as u16).unwrap_or(0);
    let h = art.len() as u16;
    if area.width >= w && area.height >= h + 2 {
        let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h - 2) / 2, width: w, height: h };
        f.render_widget(Paragraph::new(art), r);
        let t = "Opening the memory…";
        let x = area.x + (area.width.saturating_sub(t.chars().count() as u16)) / 2;
        f.render_widget(
            Paragraph::new(Span::styled(t, theme::dim())),
            Rect { x, y: r.y + h + 1, width: t.chars().count() as u16, height: 1 },
        );
    } else {
        f.render_widget(Paragraph::new(Span::styled(" Opening the memory…", theme::dim())), area);
    }
}

fn block<'a>(title: &str, focused: bool) -> Block<'a> {
    let title = if title.is_empty() {
        Span::raw("")
    } else if focused {
        Span::styled(format!(" {title} "), theme::button_main())
    } else {
        Span::styled(format!(" {title} "), theme::heading())
    };
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::border(focused))
        .title(title)
}

/// A pill: a key or a button in the header and footer.
fn draw_working(f: &mut Frame, app: &App, area: Rect) {
    let Some(j) = app.jobs.first() else { return };
    let ms = j.started.elapsed().as_millis() as usize;
    let secs = ms / 1000;
    let more = if app.jobs.len() > 1 { format!("  (+{} more)", app.jobs.len() - 1) } else { String::new() };
    // how far it is, when pg says (a sync, a move, a check)
    let far = crate::sync::progress::read(&app.home).map(|p| format!(" · {p}")).unwrap_or_default();
    let left = format!(" {} {}{far}{more}  ", SPIN[ms / 100 % SPIN.len()], j.what);
    let right = format!("  {secs} s ");
    let w = (area.width as usize).saturating_sub(left.chars().count() + right.chars().count());
    // a lit stretch that runs along the bar and comes back
    let seg = (w / 5).clamp(3, 16);
    let span = w.saturating_sub(seg).max(1);
    let t = ms / 60 % (2 * span);
    let at = if t < span { t } else { 2 * span - t };
    let bar: String = (0..w).map(|i| if i >= at && i < at + seg { '━' } else { '─' }).collect();
    let (before, rest) = bar.split_at(bar.char_indices().nth(at).map(|(i, _)| i).unwrap_or(bar.len()));
    let (lit, after) =
        rest.split_at(rest.char_indices().nth(seg.min(rest.chars().count())).map(|(i, _)| i).unwrap_or(rest.len()));
    let line = Line::from(vec![
        Span::styled(left, theme::accent().add_modifier(Modifier::BOLD)),
        Span::styled(before.to_string(), Style::default().fg(theme::frame())),
        Span::styled(lit.to_string(), theme::accent().add_modifier(Modifier::BOLD)),
        Span::styled(after.to_string(), Style::default().fg(theme::frame())),
        Span::styled(right, theme::dim()),
    ]);
    f.render_widget(Paragraph::new(line), area);
}

/// The sync, said in a few letters: synced, waiting to send, failed.
fn sync_chip<'a>(app: &App) -> Option<Span<'a>> {
    let _ = crate::sync::Config::load(&app.home)?;
    let s = crate::sync::Status::load(&app.home);
    Some(if !s.error.is_empty() || !app.conflicts.is_empty() {
        Span::styled(format!("{} {} sync needs you", mark::SYNC, mark::WARN), theme::bad())
    } else if app.unsent > 0 {
        Span::styled(format!("{} {} {} to send", mark::SYNC, mark::UNSENT, app.unsent), theme::warn())
    } else if s.synced > 0 {
        Span::styled(
            format!("{} synced {}", mark::SYNC, crate::output::ago(s.synced, crate::output::now())),
            theme::ok(),
        )
    } else {
        Span::styled(format!("{} not synced yet", mark::SYNC), theme::dim())
    })
}

/// At small widths shorten the actual section names rather than
/// substituting unrelated glyphs. The User scope remains named.
fn draw_section_tabs(f: &mut Frame, app: &mut App, area: Rect) {
    if area.height == 0 {
        return;
    }
    const SHORT: [&str; super::app::N] =
        ["Home", "Proj", "Notes", "Plan", "Files", "Agents", "Act", "Sync", "Setup", "User"];
    let names_fit = SECTIONS.iter().map(|(_, _, label)| label.len() + 2).sum::<usize>() < area.width as usize;
    let short_fit = SHORT.iter().map(|label| label.len() + 2).sum::<usize>() < area.width as usize;
    let mut x = area.x + 1;
    let end = area.right();
    for (i, (section, _, label)) in SECTIONS.iter().enumerate() {
        let chosen = if app.open.is_some() { *section == Section::Notes } else { *section == app.section };
        let key = (i + 1) % 10;
        let text = if names_fit {
            format!(" {label}")
        } else if short_fit {
            format!(" {}", SHORT[i])
        } else if *section == Section::User && area.width >= 28 {
            " 0 User".into()
        } else {
            key.to_string()
        };
        let w = text.len() as u16;
        if x.saturating_add(w) > end {
            break;
        }
        let r = Rect { x, y: area.y, width: w, height: 1 };
        let hovered = app.hover.is_some_and(|(hx, hy)| r.contains((hx, hy).into()));
        let style = if chosen {
            theme::focus_text().add_modifier(Modifier::UNDERLINED)
        } else if hovered {
            theme::hovered()
        } else {
            theme::dim()
        };
        f.render_widget(Span::styled(text, style), r);
        app.hits.push((r, Hit::Section(i)));
        x += w + u16::from(area.width >= 18);
    }
    if let Some(chip) = sync_chip(app) {
        let w = chip.width() as u16 + 1;
        if x + w + 2 <= end {
            let r = Rect { x: end - w, y: area.y, width: w, height: 1 };
            f.render_widget(chip, r);
            app.hits.push((r, Hit::Button("sync".into())));
        }
    }
    if area.height > 1 {
        f.render_widget(
            Span::styled("─".repeat(area.width as usize), Style::default().fg(theme::frame())),
            Rect { y: area.y + 1, height: 1, ..area },
        );
    }
}

fn draw_page_header(f: &mut Frame, app: &mut App, area: Rect) {
    let section = if app.open.is_some() { Section::Notes } else { app.section };
    let name = SECTIONS[super::app::index(section)].2;
    let label = match section {
        Section::Home | Section::Notes | Section::Plan | Section::Files | Section::Agents | Section::Activity => app
            .open
            .as_ref()
            .map(|note| note.project.as_str())
            .or_else(|| app.project.as_ref().map(|project| project.name.as_str()))
            .map(|project| format!("{name} · {project}"))
            .unwrap_or_else(|| name.to_owned()),
        _ => name.to_owned(),
    };
    let options: &[(&str, &str)] = if app.open.is_some() {
        &[("Ctrl+K Open", "palette")]
    } else {
        match section {
            Section::User => &[("/ Find", "page-user-find"), ("n Add", "page-user-add")],
            Section::Notes if app.project.is_some() => {
                &[("/ Find", "search"), ("n New note", "notebook-new"), ("Ctrl+K Open", "palette")]
            }
            Section::Home if app.project.is_some() => &[("Ctrl+K Open", "palette"), ("4 Plan", "page-plan")],
            Section::Activity => &[("F5 Refresh", "page-refresh")],
            Section::Plan => &[("a Add step", "page-step")],
            _ => &[("Ctrl+K Open", "palette")],
        }
    };
    let mut end = area.right().saturating_sub(1);
    let minimum = area.x + area.width.min(23);
    for (title, click) in options.iter().rev() {
        let width = title.len() as u16;
        if end < minimum + width + 2 {
            continue;
        }
        let rect = Rect { x: end - width, width, height: 1, ..area };
        f.render_widget(Span::styled(*title, theme::dim()), rect);
        app.hits.push((rect, Hit::Button((*click).into())));
        end -= width + 3;
    }
    let width = end.saturating_sub(area.x).saturating_sub(1);
    f.render_widget(
        Span::styled(format!(" {}", fit(&label, width.saturating_sub(1) as usize)), theme::focus_text()),
        Rect { width, ..area },
    );
    f.render_widget(Span::styled("─".repeat(area.width as usize), theme::faint()), Rect { y: area.y + 1, ..area });
}

fn draw_tabs(f: &mut Frame, app: &mut App, area: Rect) {
    let active = app.active_tab();
    let mut x = area.x;
    let end = area.x + area.width;
    let here = app.project_name().unwrap_or_default();
    // Keep the focused tab and its close target on screen, even when
    // switching with the keyboard beyond the initially visible set.
    let capacity = (area.width as usize / 29).max(1);
    let start = active.unwrap_or(0).saturating_add(1).saturating_sub(capacity);
    for (i, (project, rel)) in app.tab_order.iter().enumerate().skip(start) {
        let name = app
            .titles
            .get(&(project.clone(), rel.clone()))
            .cloned()
            .unwrap_or_else(|| rel.trim_end_matches(".md").rsplit('/').next().unwrap_or(rel).to_string());
        let name = if *project != here { format!("{project}: {name}") } else { name };
        let dirty = if active == Some(i) {
            app.open.as_ref().is_some_and(|o| o.ed.dirty)
        } else {
            app.tabs.iter().any(|t| t.project == *project && t.rel == *rel && t.ed.dirty)
        };
        let room = area.width.saturating_sub(7).min(22) as usize;
        let label = format!(" {}{} ", ellipsis(&name, room), if dirty { " ●" } else { "" });
        let w = Span::raw(label.as_str()).width() as u16;
        if x.saturating_add(w + 3) > end {
            f.render_widget(Span::styled("…", theme::faint()), Rect { x, y: area.y, width: 1, height: 1 });
            break;
        }
        let style = if active == Some(i) { theme::button_main() } else { theme::button() };
        let r = Rect { x, y: area.y, width: w, height: 1 };
        f.render_widget(Span::styled(label, style), r);
        app.hits.push((r, Hit::Tab(i)));
        let c = Rect { x: x + w, y: area.y, width: 2, height: 1 };
        f.render_widget(Span::styled("× ", style), c);
        app.hits.push((c, Hit::TabClose(i)));
        x += w + 3;
    }
}

/// How far a version is: a bar of `cells`, done ones lit.
fn progress(done: usize, all: usize, cells: usize) -> [Span<'static>; 2] {
    let lit = (done * cells + all / 2).checked_div(all).unwrap_or(0).min(cells);
    // one line, lit as far as done: ━ is in every terminal font (▰ is not)
    [Span::styled("━".repeat(lit), theme::accent()), Span::styled("━".repeat(cells - lit), theme::faint())]
}

/// Rows kept in sight above and below the cursor in a list.
const SCROLL_MARGIN: usize = 3;

fn draw_list(f: &mut Frame, app: &mut App, area: Rect, section: Section, lines: Vec<Line<'static>>, empty: &str) {
    let total = lines.len();
    let mut lines = lines;
    draw_window(f, app, area, section, total, empty, |_, i| std::mem::take(&mut lines[i]));
}

/// Format only the rows on screen. Keep the active row, hover, drag targets
/// and hit rectangles in the same coordinate system on every terminal size.
fn draw_window(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    section: Section,
    total: usize,
    empty: &str,
    mut line_at: impl FnMut(&App, usize) -> Line<'static>,
) {
    let k = super::app::index(section);
    if total == 0 {
        f.render_widget(
            Paragraph::new(Span::styled(format!(" {empty}"), theme::dim())).wrap(Wrap { trim: false }),
            area,
        );
        return;
    }
    if area.height == 0 || area.width == 0 {
        return;
    }
    let long = total > area.height as usize;
    let width = if long { area.width.saturating_sub(1) } else { area.width };
    let height = area.height as usize;
    app.page[k] = height;
    let cur = app.cur[k];
    // rows kept in sight above and below the cursor, as editors keep them:
    // the list moves before the cursor reaches its edge
    let margin = SCROLL_MARGIN.min(height.saturating_sub(1) / 2);
    if cur < app.top[k] + margin {
        app.top[k] = cur.saturating_sub(margin);
    }
    if cur + margin >= app.top[k] + height {
        app.top[k] = (cur + margin + 1).saturating_sub(height);
    }
    app.top[k] = app.top[k].min(total.saturating_sub(height));
    let focused = app.focus == Focus::Main && app.modal.is_none() && app.open.is_none();
    let dragging = app.drag_over.is_some() && section == Section::Notes;
    for row in app.top[k]..(app.top[k] + height).min(total) {
        let line = line_at(app, row);
        let y = area.y + (row - app.top[k]) as u16;
        let r = Rect { x: area.x, y, width, height: 1 };
        let hovered = app.hover.is_some_and(|(hx, hy)| hy == y && hx >= r.x && hx < r.x + r.width);
        let target = dragging && app.drag_over == Some(row);
        let style = if target {
            Some(theme::chosen().add_modifier(Modifier::UNDERLINED))
        } else if row == cur && section == Section::User {
            Some(theme::text().add_modifier(Modifier::BOLD))
        } else if row == cur && focused {
            Some(if matches!(section, Section::Home | Section::Activity) {
                theme::focus_text()
            } else {
                theme::chosen()
            })
        } else if row == cur {
            Some(if matches!(section, Section::Home | Section::Activity) {
                theme::text().add_modifier(Modifier::UNDERLINED)
            } else {
                theme::chosen_idle()
            })
        } else if hovered {
            Some(theme::hovered())
        } else {
            None
        };
        let bar = if row == cur {
            Span::styled(
                mark::BAR,
                if focused && section != Section::User {
                    theme::chosen()
                } else {
                    theme::accent().add_modifier(Modifier::BOLD)
                },
            )
        } else {
            Span::raw(" ")
        };
        let mut spans = vec![bar];
        spans.extend(line.spans);
        let mut line = cut_line(Line::from(spans), width as usize);
        if let Some(st) = style {
            // the chosen row in one colour, so it reads at once
            line = Line::from(line.spans.into_iter().map(|sp| sp.style(st)).collect::<Vec<_>>());
        }
        if section == Section::Notes && (row == cur || hovered) {
            f.buffer_mut().set_style(r, Style::default().bg(theme::hover_bg()));
        }
        f.render_widget(line, r);
        app.hits.push((r, Hit::Row(row)));
    }
    if long && area.height > 1 && area.width > 1 {
        let mut state = ScrollbarState::new(total.saturating_sub(height) + 1).position(app.top[k]);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .thumb_symbol("│")
                .track_symbol(Some("│"))
                .thumb_style(theme::dim())
                .track_style(theme::faint()),
            area,
            &mut state,
        );
    }
}

/// "Notes  3/12": where the chosen row is.
fn titled(name: &str, app: &App, section: Section) -> String {
    let n = app.rows(section);
    let k = super::app::index(section);
    if n == 0 { name.to_string() } else { format!("{name}  {}/{n}", app.cur[k] + 1) }
}

/// A row of Home as a line.
fn home_line(r: &HomeRow) -> Line<'static> {
    match r {
        HomeRow::Title(t) => Line::from(Span::styled(t.clone(), theme::heading())),
        HomeRow::Version(name, done, all) => {
            let mut spans = vec![Span::styled(format!("{name}  "), theme::heading())];
            spans.extend(progress(*done, *all, 16));
            spans.push(Span::styled(format!("  {done}/{all} done"), theme::faint()));
            Line::from(spans)
        }
        HomeRow::Line(t) => Line::from(Span::styled(format!("  {t}"), theme::faint())),
        HomeRow::Question(_, q) => Line::from(Span::styled(format!("  ! {q}"), theme::text())),
        HomeRow::Decision(_, title, id) => Line::from(Span::styled(format!("  {id}  {title}"), theme::text())),
        HomeRow::Stats(a, b) => Line::from(Span::styled(format!("  {a} open · {b} waiting"), theme::dim())),
        HomeRow::Jump(_, label) => Line::from(Span::styled(format!("  {label}"), theme::text())),
        HomeRow::Blank => Line::from(""),
        HomeRow::Goal(g) => Line::from(Span::styled(
            if g.is_empty() { "(none yet: Enter writes it)".into() } else { g.clone() },
            theme::text(),
        )),
        HomeRow::Step(n, t, by) => Line::from(vec![
            Span::styled(format!("  {} ", mark::TODO), theme::accent()),
            Span::styled(format!("{n:>3}. "), theme::faint()),
            Span::styled(t.clone(), theme::text()),
            Span::styled(if by.is_empty() { String::new() } else { format!("   {by}") }, theme::warn()),
        ]),
        HomeRow::Due(rel, d, left) => Line::from(vec![
            Span::styled(format!("  {} ", mark::NOTE), theme::faint()),
            Span::styled(rel.clone(), theme::text()),
            Span::styled(
                format!("   due {d} ({})", crate::project::items::when(*left)),
                if *left < 0 { theme::bad() } else { theme::warn() },
            ),
        ]),
        HomeRow::Recent(rel, title) => Line::from(vec![
            Span::styled(format!("  {} ", mark::NOTE), theme::accent()),
            Span::styled(title.clone(), theme::text()),
            Span::styled(format!("   {}", rel.rsplit_once('/').map(|(f, _)| f).unwrap_or("")), theme::faint()),
        ]),
        HomeRow::Lately(at, who, what, _) => Line::from(vec![
            Span::styled(format!("  {:>8}  ", crate::output::ago(*at, crate::output::now())), theme::faint()),
            Span::styled(what.clone(), theme::text()),
            Span::styled(format!("   {who}"), theme::faint()),
        ]),
        HomeRow::Agent(who, doing) => Line::from(vec![
            Span::styled(format!("  {} ", mark::AGENTS), theme::ok()),
            Span::styled(format!("{who}  "), theme::text().add_modifier(Modifier::BOLD)),
            Span::styled(doing.clone(), theme::dim()),
        ]),
        HomeRow::Sync(t, bad) => Line::from(vec![
            Span::styled(format!("  {} ", mark::SYNC), theme::accent()),
            Span::styled(t.clone(), if *bad { theme::bad() } else { theme::dim() }),
        ]),
        HomeRow::Handoff(h, t) => Line::from(vec![
            Span::styled(format!("  {} ", mark::HANDOFF), theme::faint()),
            Span::styled(format!("{h}  "), theme::dim()),
            Span::styled(crate::output::one_line(t, 160), theme::text()),
        ]),
        HomeRow::Projects => Line::from(vec![
            Span::styled(format!("  {} ", mark::PROJECTS), theme::accent()),
            Span::styled("Choose a project", theme::text().add_modifier(Modifier::BOLD)),
        ]),
    }
}

/// One Home feed at all widths. A larger viewport exposes more of the
/// same project work rather than reordering it into separate panels.
fn draw_home(f: &mut Frame, app: &mut App, area: Rect) {
    if app.project.is_none() {
        return draw_home_welcome(f, app, area);
    }
    let now = crate::output::now();
    let muted = theme::dim();
    let strong = theme::text().add_modifier(Modifier::BOLD);
    let lines = app
        .home_list
        .iter()
        .map(|row| match row {
            HomeRow::Goal(goal) => Line::from(vec![
                Span::styled(" ", theme::text()),
                Span::styled(if goal.is_empty() { "No goal recorded".to_string() } else { goal.clone() }, strong),
            ]),
            HomeRow::Title(title) => Line::from(Span::styled(format!(" {title}"), strong)),
            HomeRow::Step(n, step, claim) => Line::from(vec![
                Span::styled(format!("  {:>2}. ", n), muted),
                Span::styled(step.clone(), theme::text()),
                Span::styled(if claim.is_empty() { String::new() } else { format!("  ·  {claim}") }, muted),
            ]),
            HomeRow::Version(v, done, total) => Line::from(vec![
                Span::styled(format!(" NEXT · {v}"), theme::heading()),
                Span::styled(format!("  {done}/{total} done"), muted),
            ]),
            HomeRow::Question(_, q) => {
                Line::from(vec![Span::styled("  ! ", muted), Span::styled(q.clone(), theme::text())])
            }
            HomeRow::Decision(_, title, id) => {
                Line::from(vec![Span::styled(format!("  {id}  "), muted), Span::styled(title.clone(), theme::text())])
            }
            HomeRow::Stats(open, waiting) => {
                Line::from(Span::styled(format!(" {open} open  ·  {waiting} waiting"), muted))
            }
            HomeRow::Jump(_, label) => Line::from(Span::styled(format!("  {label}"), theme::text())),
            HomeRow::Due(rel, date, _) => Line::from(vec![
                Span::styled(format!("  ! {date}  "), theme::warn()),
                Span::styled(rel.clone(), theme::text()),
            ]),
            HomeRow::Recent(_, title) => Line::from(vec![
                Span::styled(format!("  {} ", theme::semantic_icon("\u{f15c}", ":")), theme::link()),
                Span::styled(title.clone(), theme::text()),
            ]),
            HomeRow::Lately(at, by, what, _) => Line::from(vec![
                Span::styled(format!("  {}  {by}  ", crate::output::ago(*at, now)), muted),
                Span::styled(crate::output::one_line(what, 150), theme::text()),
            ]),
            HomeRow::Agent(who, doing) => Line::from(vec![
                Span::styled(format!("  {} {who}  ", theme::semantic_icon("\u{f007}", "@")), theme::accent()),
                Span::styled(doing.clone(), muted),
            ]),
            HomeRow::Sync(value, alert) => {
                Line::from(Span::styled(format!("  {value}"), if *alert { theme::warn() } else { muted }))
            }
            HomeRow::Handoff(title, _) => Line::from(vec![
                Span::styled("  Latest · ", theme::faint()),
                Span::styled(title.clone(), theme::text()),
            ]),
            HomeRow::Line(value) => Line::from(Span::styled(format!("  {value}"), muted)),
            HomeRow::Projects => Line::from(Span::styled("  Choose a project", theme::accent())),
            HomeRow::Blank => Line::raw(""),
        })
        .collect();
    draw_list(f, app, area, Section::Home, lines, "No project work recorded yet.");
}

fn draw_home_welcome(f: &mut Frame, app: &mut App, area: Rect) {
    let lines: Vec<Line<'static>> = app.home_list.iter().map(home_line).collect();
    // the rows in cards: a card starts at a heading, ends at a blank row
    let mut goal: Option<usize> = None;
    let mut cards: Vec<(String, Vec<usize>)> = Vec::new();
    let mut open = false;
    for (i, r) in app.home_list.iter().enumerate() {
        match r {
            HomeRow::Goal(_) => goal = Some(i),
            HomeRow::Blank => open = false,
            HomeRow::Title(t) => {
                cards.push((t.clone(), Vec::new()));
                open = true;
            }
            HomeRow::Version(..) => {
                cards.push(("Now".into(), vec![i]));
                open = true;
            }
            _ => {
                if !open {
                    cards.push((String::new(), Vec::new()));
                    open = true;
                }
                if let Some(c) = cards.last_mut() {
                    c.1.push(i);
                }
            }
        }
    }
    let cur = app.cur[super::app::index(Section::Home)];
    let focused = app.focus == Focus::Main && app.modal.is_none() && app.open.is_none();
    let mut rest = area;
    let art = banner();
    let art_w = art.first().map(|l| l.width() as u16).unwrap_or(0);
    let name = app.project.as_ref().map(|p| p.name.clone()).unwrap_or_default();
    if rest.height >= 28 && rest.width >= art_w + 4 {
        // the banner on top; the project and its goal beside it when there is room
        let h = art.len() as u16 + 1;
        let top = Rect { height: h, ..rest };
        let beside = rest.width >= art_w + 34;
        let art_x = if beside { top.x + 1 } else { top.x + (top.width - art_w) / 2 };
        f.render_widget(Paragraph::new(art), Rect { x: art_x, y: top.y, width: art_w, height: h - 1 });
        rest = Rect { y: rest.y + h, height: rest.height - h, ..rest };
        if let Some(g) = goal {
            if beside {
                let r = Rect { x: top.x + art_w + 3, y: top.y, width: top.width - art_w - 3, height: h - 1 };
                draw_goal(f, app, r, &name, g, cur, focused);
            } else {
                let r = Rect { height: goal_height(app, g, rest.width).min(rest.height), ..rest };
                draw_goal(f, app, r, &name, g, cur, focused);
                rest = Rect { y: rest.y + r.height, height: rest.height - r.height, ..rest };
            }
        }
    } else if let Some(g) = goal {
        let r = Rect { height: goal_height(app, g, rest.width).min(rest.height), ..rest };
        draw_goal(f, app, r, &name, g, cur, focused);
        rest = Rect { y: rest.y + r.height, height: rest.height - r.height, ..rest };
    }
    let left_titles = ["Now", "Next steps", "Due soon", "Recent notes", "Lately"];
    let (left, right): (Vec<_>, Vec<_>) = cards.into_iter().partition(|(t, _)| left_titles.contains(&t.as_str()));
    if rest.width >= 90 && !right.is_empty() {
        let c = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(app.home_split), Constraint::Percentage(100 - app.home_split)])
            .split(rest);
        split_edge(app, super::app::Split::Home, rest, c[1].x);
        draw_column(f, app, c[0], &left, &lines, cur, focused);
        draw_column(f, app, c[1], &right, &lines, cur, focused);
    } else {
        let all: Vec<(String, Vec<usize>)> = left.into_iter().chain(right).collect();
        draw_column(f, app, rest, &all, &lines, cur, focused);
    }
}

/// PARAGMA in block letters with their shadow, from the banner's pixels
/// (.github/assets/banner.txt: # a pixel, two cells wide).
fn banner() -> Vec<Line<'static>> {
    const ART: &str = include_str!("../../.github/assets/banner.txt");
    let px: Vec<Vec<bool>> =
        ART.lines().filter(|l| !l.trim().is_empty()).map(|l| l.trim().chars().map(|c| c == '#').collect()).collect();
    let h = px.len();
    let w = px.iter().map(Vec::len).max().unwrap_or(0) * 2;
    let on = |r: usize, c: usize| px.get(r).and_then(|row| row.get(c / 2)).copied().unwrap_or(false) && c < w;
    let (main, shade) = theme::banner();
    (0..=h)
        .map(|r| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut run = String::new();
            let mut style = Style::default();
            for c in 0..=w {
                // a pixel, else the shadow of the one up and to the left
                let (ch, st) = if r < h && on(r, c) {
                    ('█', Style::default().fg(main))
                } else if r >= 1 && c >= 1 && on(r - 1, c - 1) {
                    ('█', Style::default().fg(shade))
                } else {
                    (' ', Style::default())
                };
                if st != style && !run.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut run), style));
                }
                style = st;
                run.push(ch);
            }
            spans.push(Span::styled(run, style));
            Line::from(spans)
        })
        .collect()
}

/// How tall the goal's card is: its words over the width, three lines at most.
fn goal_height(app: &App, row: usize, width: u16) -> u16 {
    let goal = match app.home_list.get(row) {
        Some(HomeRow::Goal(g)) => g.clone(),
        _ => String::new(),
    };
    wrap_words(&goal, width.saturating_sub(2).max(10) as usize).len().clamp(1, 3) as u16 + 2
}

/// The project and its goal, beside the banner or across the top.
#[allow(clippy::too_many_arguments)]
fn draw_goal(f: &mut Frame, app: &mut App, area: Rect, name: &str, row: usize, cur: usize, focused: bool) {
    let here = row == cur && focused;
    let b = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::border(here))
        .title(Span::styled(format!(" {name} "), theme::heading()))
        .title_bottom(Span::styled(" goal ", theme::faint()));
    let inner = b.inner(area);
    f.render_widget(b, area);
    let goal = match app.home_list.get(row) {
        Some(HomeRow::Goal(g)) if !g.is_empty() => g.clone(),
        _ => "(no goal yet: Enter writes it)".into(),
    };
    let st = if here { theme::chosen() } else { theme::text() };
    f.render_widget(Paragraph::new(Span::styled(goal, st)).wrap(Wrap { trim: true }), inner);
    app.hits.push((inner, Hit::Row(row)));
}

/// Cards one under another, each as tall as its rows; the last one cut to
/// what is left of the column.
fn draw_column(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    cards: &[(String, Vec<usize>)],
    lines: &[Line<'static>],
    cur: usize,
    focused: bool,
) {
    let mut y = area.y;
    let end = area.y + area.height;
    for (i, (title, rows)) in cards.iter().enumerate() {
        if y + 2 >= end {
            break;
        }
        // the last card takes what is left of the column: no empty space below
        let h = if i + 1 == cards.len() { end - y } else { (rows.len() as u16 + 2).min(end - y) };
        draw_card(f, app, Rect { y, height: h, ..area }, title, rows, lines, cur, focused);
        y += h;
    }
}

/// A card: its frame lit when the cursor is in it, its rows with the chosen
/// one lit (›) and the one the mouse is over lit by its letters.
#[allow(clippy::too_many_arguments)]
fn draw_card(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    title: &str,
    rows: &[usize],
    lines: &[Line<'static>],
    cur: usize,
    focused: bool,
) {
    let here = rows.contains(&cur) && focused;
    let b = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::border(here))
        .title(if title.is_empty() { Span::raw("") } else { Span::styled(format!(" {title} "), theme::heading()) });
    let inner = b.inner(area);
    f.render_widget(b, area);
    // a handoff in full, its words wrapped over the card
    if let [row] = rows
        && let Some(HomeRow::Handoff(h, t)) = app.home_list.get(*row)
    {
        let chosen = *row == cur;
        let text = vec![
            Line::from(vec![
                Span::styled(if chosen { mark::BAR } else { " " }, theme::chosen()),
                Span::styled(format!("{} {h}", mark::HANDOFF), theme::faint()),
            ]),
            Line::from(Span::styled(format!(" {}", crate::output::flat(t, 2000)), theme::text())),
        ];
        f.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
        app.hits.push((inner, Hit::Row(*row)));
        return;
    }
    // what was done lately: each in full, on two lines at most
    if title == "Lately" {
        let w = inner.width as usize;
        let mut y = inner.y;
        let now = crate::output::now();
        for &row in rows {
            let Some(HomeRow::Lately(at, who, what, _)) = app.home_list.get(row) else { continue };
            if y >= inner.y + inner.height {
                break;
            }
            let head = format!("{:>9}  ", crate::output::ago(*at, now));
            // who did it under when (its agent's first word), the text beside
            let agent: String = who.split([' ', '·']).next().unwrap_or("").chars().take(9).collect();
            let body = crate::output::flat(what, 400);
            let room = w.saturating_sub(head.chars().count() + 1).max(10);
            let mut parts = wrap_words(&body, room);
            if parts.len() > 2 {
                parts.truncate(2);
                parts[1] = ellipsis(&format!("{} …", parts[1]), room);
            }
            let n = (parts.len() as u16).min(inner.y + inner.height - y);
            let r = Rect { y, height: n, ..inner };
            let chosen = row == cur;
            let hovered =
                app.hover.is_some_and(|(hx, hy)| hy >= r.y && hy < r.y + r.height && hx >= r.x && hx < r.x + r.width);
            let st = if chosen && focused {
                theme::chosen()
            } else if hovered {
                theme::hovered()
            } else {
                theme::text()
            };
            let text: Vec<Line> = parts
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let lead = if i == 0 {
                        Span::styled(format!("{}{head}", if chosen { mark::BAR } else { " " }), theme::faint())
                    } else {
                        Span::styled(format!(" {agent:>9}  "), theme::faint())
                    };
                    Line::from(vec![lead, Span::styled(p.clone(), st)])
                })
                .collect();
            f.render_widget(Paragraph::new(text), r);
            app.hits.push((r, Hit::Row(row)));
            y += n;
        }
        return;
    }
    // more rows than room: the last line says how many are not shown
    let room = inner.height as usize;
    let cut = rows.len() > room && room > 0;
    if cut {
        let r = Rect { y: inner.y + inner.height - 1, height: 1, ..inner };
        let left = rows.len() - (room - 1);
        f.render_widget(Paragraph::new(Span::styled(format!("   … and {left} more"), theme::faint())), r);
    }
    for (k, &row) in rows.iter().enumerate() {
        if k >= if cut { room - 1 } else { room } {
            break;
        }
        let r = Rect { y: inner.y + k as u16, height: 1, ..inner };
        let hovered = app.hover.is_some_and(|(hx, hy)| hy == r.y && hx >= r.x && hx < r.x + r.width);
        let chosen = row == cur && app.home_list.get(row).is_some_and(HomeRow::acts);
        let mut spans = vec![Span::styled(if chosen { mark::BAR } else { " " }, theme::chosen())];
        spans.extend(lines[row].spans.clone());
        let mut line = cut_line(Line::from(spans), r.width as usize);
        if chosen {
            let st = if focused { theme::chosen() } else { theme::chosen_idle() };
            line = Line::from(line.spans.into_iter().map(|sp| sp.style(st)).collect::<Vec<_>>());
        } else if hovered && app.home_list.get(row).is_some_and(HomeRow::acts) {
            line = Line::from(line.spans.into_iter().map(|sp| sp.style(theme::hovered())).collect::<Vec<_>>());
        }
        f.render_widget(line, r);
        app.hits.push((r, Hit::Row(row)));
    }
}

fn draw_user(f: &mut Frame, app: &mut App, area: Rect) {
    use super::user::Row;
    let title = if app.user.active { format!("{} · private on this device", app.user.name) } else { "User".into() };
    let title = titled(&title, app, Section::User);
    let b = block(&title, app.focus == Focus::Main);
    let inner = b.inner(area);
    f.render_widget(b, area);
    if inner.height == 0 {
        return;
    }
    let breadcrumb = if app.user.failed {
        "Could not open User memory. Press F5 to retry.".into()
    } else if !app.user.active {
        "Press Enter to open User memory.".into()
    } else {
        let scope = app.user.category.as_deref().unwrap_or("All categories");
        if app.user.query.is_empty() {
            format!(" {scope}  ·  Recently changed")
        } else {
            format!(" {scope}  ·  Find: {}", crate::output::one_line(&app.user.query, 80))
        }
    };
    f.render_widget(Line::styled(breadcrumb, theme::dim()), Rect { height: 1, ..inner });
    if !app.user.active || app.user.failed {
        return;
    }
    let lines = app
        .user
        .rows
        .iter()
        .map(|r| match r {
            Row::Category(name, count) => Line::from(vec![
                Span::raw("   "),
                Span::raw(crate::output::one_line(name, 85)),
                Span::styled(format!("  {count}"), theme::dim()),
            ]),
            Row::Note { id, title, category, updated } => Line::from(vec![
                Span::styled(format!("p{id:<4} "), theme::dim()),
                Span::raw(title.clone()),
                Span::styled(format!("  {category}  ·  {}", crate::output::date(*updated)), theme::dim()),
            ]),
        })
        .collect();
    let area = Rect { y: inner.y + 1, height: inner.height.saturating_sub(1), ..inner };
    draw_list(f, app, area, Section::User, lines, "No notes here yet. Press n to add one.");
}

fn draw_projects(f: &mut Frame, app: &mut App, area: Rect) {
    let t = titled("Project library", app, Section::Projects);
    let b = block(&t, app.focus == Focus::Main);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let current = app.project.as_ref().map(|p| p.name.clone()).unwrap_or_default();
    let lines: Vec<Line<'static>> = app
        .projects
        .iter()
        .map(|p| {
            let m = if p.name == current { format!("{} ", mark::CURRENT) } else { "  ".to_string() };
            Line::from(vec![
                Span::styled(m, theme::accent()),
                Span::styled(format!("{:<28}", p.name), theme::text().add_modifier(Modifier::BOLD)),
                Span::styled(format!("{:>5} notes   ", p.notes), theme::dim()),
                Span::styled(
                    format!("{:>3} open steps   ", p.open),
                    if p.open > 0 { theme::accent() } else { theme::dim() },
                ),
                Span::styled(
                    if p.last.is_empty() { String::new() } else { format!("last handoff {}", p.last) },
                    theme::faint(),
                ),
            ])
        })
        .collect();
    draw_list(f, app, inner, Section::Projects, lines, "No projects yet. Press n to make one.");
}

fn no_project(f: &mut Frame, area: Rect, title: &str) {
    let b = block(title, true);
    let inner = b.inner(area);
    f.render_widget(b, area);
    f.render_widget(Paragraph::new(Span::styled("Choose a project first (2: Projects).", theme::dim())), inner);
}

fn draw_plan(f: &mut Frame, app: &mut App, area: Rect) {
    if app.project.is_none() {
        return no_project(f, area, "Plan");
    }
    let t = titled("Plan", app, Section::Plan);
    let b = block(&t, app.focus == Focus::Main);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let claims: std::collections::HashMap<usize, String> =
        app.agents.iter().flat_map(|a| a.steps.iter().map(move |s| (*s, a.who.clone()))).collect();
    let lines: Vec<Line<'static>> = app
        .plan_rows()
        .into_iter()
        .map(|r| match r {
            PlanRow::Goal(g) => Line::from(vec![
                Span::styled("Goal  ", theme::heading()),
                Span::styled(if g.is_empty() { "(none yet)".into() } else { g }, theme::text()),
            ]),
            PlanRow::Version(name, done, all) => {
                let mut spans = vec![Span::styled(format!("{name:<8}"), theme::heading()), Span::raw("  ")];
                spans.extend(progress(done, all, 12));
                spans.push(Span::styled(format!("  {done}/{all}"), theme::faint()));
                Line::from(spans)
            }
            PlanRow::Title(t) => Line::from(Span::styled(t, theme::heading())),
            PlanRow::Fold(what, count, open) => Line::from(vec![
                Span::styled(
                    if open { format!("{} ", mark::FOLDER_OPEN) } else { format!("{} ", mark::FOLDER) },
                    theme::faint(),
                ),
                Span::styled(
                    match what {
                        FoldOf::Later => "Left for later",
                        FoldOf::Done => "Done",
                    },
                    theme::dim().add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {count}"), theme::faint()),
                Span::styled(if open { "" } else { "   Enter shows them" }, theme::faint()),
            ]),
            PlanRow::Step(n, s) => {
                let (m, style) = if s.done {
                    (mark::DONE, theme::dim().add_modifier(Modifier::CROSSED_OUT))
                } else if s.deferred {
                    (mark::LATER, theme::dim())
                } else {
                    (mark::TODO, theme::text())
                };
                Line::from(vec![
                    Span::styled(format!("  {m} "), if s.done { theme::ok() } else { theme::accent() }),
                    Span::styled(format!("{n:>3}. "), theme::faint()),
                    Span::styled(s.text.clone(), style),
                    Span::styled(if s.deferred { "  (later)".to_string() } else { String::new() }, theme::faint()),
                    Span::styled(
                        claims.get(&n).filter(|_| !s.done).map(|w| format!("   taken by {w}")).unwrap_or_default(),
                        theme::warn(),
                    ),
                ])
            }
            PlanRow::Question(n, q) => Line::from(vec![
                Span::styled(
                    if q.answer.is_some() { format!("  {} ", mark::DONE) } else { format!("  {} ", mark::QUESTION) },
                    theme::warn(),
                ),
                Span::styled(format!("{n}. {}", q.text), theme::text()),
                Span::styled(q.answer.map(|a| format!("  → {a}")).unwrap_or_default(), theme::dim()),
            ]),
            PlanRow::Handoff(h) => Line::from(vec![
                Span::styled(format!("  {} ", mark::HANDOFF), theme::faint()),
                Span::styled(format!("{}  ", h.heading), theme::dim()),
                Span::styled(crate::output::one_line(&h.text, 120), theme::faint()),
            ]),
        })
        .collect();
    draw_list(f, app, inner, Section::Plan, lines, "");
}

/// Display category only. Actual preview capabilities come from the local adapter;
/// drawing a row never opens the file or its original source.
fn file_kind(rel: &str) -> &'static str {
    let ext = std::path::Path::new(rel).extension().and_then(|s| s.to_str()).unwrap_or("");
    match ext.to_ascii_lowercase().as_str() {
        "pdf" => "PDF",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "tif" | "tiff" | "bmp" | "svg" | "heic" => "Image",
        "wav" | "flac" | "ogg" | "mp3" | "m4a" => "Audio",
        "txt" | "md" | "markdown" => "Text",
        "xlsx" | "xlsm" | "pptx" | "docx" => "Office",
        _ if crate::code::lang::Lang::of(rel).is_some() => "Code",
        _ => "File",
    }
}

fn draw_files(f: &mut Frame, app: &mut App, area: Rect) {
    use crate::project::attach::size;
    if app.project.is_none() {
        return no_project(f, area, "Files");
    }
    let mut list = area;
    if area.width >= 76
        && area.height >= 12
        && let Some(file) = app.files.get(app.cur())
    {
        let width = (area.width / 3).clamp(31, 54);
        list.width -= width;
        let card = Rect { x: list.right(), width, ..area };
        let frame = block(file_kind(&file.rel), false);
        let body = frame.inner(card);
        f.render_widget(frame, card);
        let mut details = vec![
            Line::from(Span::styled(
                super::file_actions::visible(if file.title.is_empty() { &file.rel } else { &file.title }, 256),
                theme::heading(),
            )),
            Line::from(Span::styled(
                format!("{}  ·  {}  ·  v{}", size(file.size), file.date, file.versions + 1),
                theme::dim(),
            )),
            Line::from(""),
            Line::from(Span::styled("With note", theme::faint())),
            Line::from(Span::styled(super::file_actions::visible(&file.note, 256), theme::link())),
        ];
        if !file.description.is_empty() {
            details.push(Line::from(Span::styled(super::file_actions::visible(&file.description, 256), theme::text())));
        }
        if !file.tags.is_empty() {
            details.push(Line::from(Span::styled(
                super::file_actions::visible(&file.tags.join(" · "), 160),
                theme::accent(),
            )));
        }
        if !file.source.is_empty() {
            details.push(Line::from(""));
            details.push(Line::from(Span::styled("Original path", theme::faint())));
            details.push(Line::from(Span::styled(super::file_actions::visible(&file.source, 256), theme::dim())));
        }
        if file.reference.is_some() {
            details.push(Line::from(""));
            details.push(Line::from(Span::styled("Local preview", theme::faint())));
            details.push(Line::from(Span::styled(
                crate::docs::local::capabilities(std::path::Path::new(&file.rel)),
                theme::dim(),
            )));
        }
        f.render_widget(Paragraph::new(details).wrap(Wrap { trim: false }), body);
    }
    let t = titled("Files kept with notes", app, Section::Files);
    let b = block(&t, app.focus == Focus::Main);
    let inner = b.inner(list);
    f.render_widget(b, list);
    draw_window(
        f,
        app,
        inner,
        Section::Files,
        app.files.len(),
        "No files kept with notes. Press a, or drop a file on the window (a workbook, a contract, a deck...).",
        |app, i| {
            let file = &app.files[i];
            let w = inner.width.saturating_sub(19).clamp(8, 40) as usize;
            Line::from(vec![
                Span::styled(format!("{:<6}", file_kind(&file.rel)), theme::accent()),
                Span::styled(
                    format!(
                        "{:<w$}",
                        ellipsis(
                            &super::file_actions::visible(
                                if file.title.is_empty() { &file.rel } else { &file.title },
                                256
                            ),
                            w
                        )
                    ),
                    theme::text(),
                ),
                Span::styled(format!("{:>9}  ", size(file.size)), theme::dim()),
                Span::styled(format!("{}  ", file.date), theme::faint()),
                Span::styled(format!("with {}", super::file_actions::visible(&file.note, 128)), theme::dim()),
                Span::styled(
                    if file.versions > 0 { format!("  v{}", file.versions + 1) } else { String::new() },
                    theme::accent(),
                ),
                Span::styled(
                    std::path::Path::new(&file.source)
                        .parent()
                        .map(|d| format!("   from {}", super::file_actions::visible(&d.to_string_lossy(), 256)))
                        .unwrap_or_default(),
                    theme::faint(),
                ),
            ])
        },
    );
}

fn draw_agents(f: &mut Frame, app: &mut App, area: Rect) {
    if app.project.is_none() {
        return no_project(f, area, "Agents");
    }
    let t = titled("Agents: the conversations working here", app, Section::Agents);
    let b = block(&t, app.focus == Focus::Main);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let now = crate::output::now();
    let mut lines: Vec<Line<'static>> = vec![Line::from(vec![
        Span::styled("→ ", theme::accent()),
        Span::styled("Tell every conversation here…", theme::text().add_modifier(Modifier::BOLD)),
        Span::styled("   they see it at their next pg command", theme::faint()),
    ])];
    for a in &app.agents {
        let (m, st, label) = match a.state {
            AgentState::AtWork => (mark::ON, theme::ok(), "at work"),
            AgentState::Stopped => (mark::WARN, theme::warn(), "stopped, no handoff"),
            AgentState::HandedOff => (mark::DONE, theme::dim(), "handed off"),
            AgentState::Quiet => (mark::OFF, theme::faint(), "looked only"),
        };
        let steps = if a.steps.is_empty() {
            String::new()
        } else {
            format!("   step {}", a.steps.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", "))
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{m} "), st),
            Span::styled(format!("{:<26}", fit(&a.who, 26)), theme::text().add_modifier(Modifier::BOLD)),
            Span::styled(format!("{:<20}", label), st),
            Span::styled(format!("{:>12}  ", crate::output::ago(a.last, now)), theme::faint()),
            Span::styled(a.doing.clone(), theme::dim()),
            Span::styled(steps, theme::warn()),
        ]));
    }
    if app.agents.is_empty() {
        lines.push(Line::from(Span::styled("  No conversation worked here in the last two days.", theme::faint())));
    }
    draw_list(f, app, inner, Section::Agents, lines, "");
}

fn draw_activity(f: &mut Frame, app: &mut App, area: Rect) {
    use super::data::ActivityKind::*;
    if app.project.is_none() {
        return no_project(f, area, "Activity");
    }
    let now = crate::output::now();
    let width = area.width as usize;
    let actor_width = if width >= 70 {
        16
    } else if width >= 42 {
        11
    } else {
        0
    };
    let time_width = if width >= 70 {
        14
    } else if width >= 42 {
        10
    } else {
        0
    };
    let event_width = width.saturating_sub(actor_width + time_width + 8).max(1);
    let headline = u16::from(area.height > 3);
    let columns = |signal: &str, event: &str, actor: &str, time: &str, emphasis: Style| {
        let mut spans = vec![
            Span::styled(format!(" {signal}  "), theme::dim()),
            Span::styled(format!("{:<event_width$}", fit(event, event_width)), emphasis),
        ];
        if actor_width != 0 {
            spans.push(Span::styled(format!(" {:<actor_width$}", fit(actor, actor_width)), theme::dim()));
            spans.push(Span::styled(format!(" {}", fit(time, time_width)), theme::dim()));
        }
        Line::from(spans)
    };
    if headline != 0 {
        f.render_widget(columns(" ", "Event", "Actor", "Time", theme::dim()), Rect { height: 1, ..area });
    }
    let list = Rect { y: area.y + headline, height: area.height.saturating_sub(headline), ..area };
    let lines = app
        .activity_lines()
        .into_iter()
        .map(|item| match item {
            super::app::ActLine::Day(d) => Line::styled(format!(" {d}"), theme::text().add_modifier(Modifier::BOLD)),
            super::app::ActLine::Row { first, count } => {
                let row = &app.activity[first];
                let (glyph, plain) = match row.kind {
                    Passed => ("\u{f00c}", "+"),
                    Failed => ("\u{f071}", "!"),
                    Decision => ("\u{f219}", "#"),
                    Skill => ("\u{f0ad}", "*"),
                    Context => ("\u{f02d}", ":"),
                    Confirmed => ("\u{f05d}", "="),
                    Automatic => ("\u{f0e7}", "~"),
                    Work => ("\u{f111}", "·"),
                };
                let who = row.who.split(" · ").next().unwrap_or(&row.who);
                let when = crate::output::ago(row.at, now);
                let mut event = if row.kind == Skill {
                    match row.what.split_once(": ") {
                        Some((label, path)) => format!("{label}: {}", path.rsplit('/').next().unwrap_or(path)),
                        None => row.what.clone(),
                    }
                } else {
                    row.what.clone()
                };
                if count > 1 {
                    event.push_str(&format!(" · +{}", count - 1));
                }
                if row.undo.is_some() {
                    event.push_str(" · undo");
                }
                let mut style = theme::text();
                if matches!(row.kind, Failed | Decision) {
                    style = style.add_modifier(Modifier::BOLD);
                }
                columns(theme::semantic_icon(glyph, plain), &event, who, &when, style)
            }
        })
        .collect();
    draw_list(f, app, list, Section::Activity, lines, "Nothing done here in the last two weeks.");
}

fn on_off(on: bool) -> Span<'static> {
    if on {
        Span::styled(format!("{} on ", mark::ON), theme::ok())
    } else {
        Span::styled(format!("{} off", mark::OFF), theme::faint())
    }
}

fn draw_sync(f: &mut Frame, app: &mut App, area: Rect) {
    let repos = matches!(app.sync_view, SyncView::Repos { .. });
    let title = match &app.sync_view {
        SyncView::Repos { moving: true, .. } => "Sync  ›  Move to GitHub: choose a repository",
        SyncView::Repos { .. } => "Sync  ›  GitHub: choose a repository",
        SyncView::Main => "Sync and backup",
    };
    let b = block(title, app.focus == Focus::Main);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let mut head: Vec<Line<'static>> = Vec::new();
    if let SyncView::Repos { login, filter, repos, .. } = &app.sync_view {
        head.push(Line::from(vec![
            Span::styled("signed in as  ", theme::faint()),
            Span::styled(login.clone(), theme::text().add_modifier(Modifier::BOLD)),
            Span::styled(format!("   {} repositories you can write to", repos.len()), theme::faint()),
        ]));
        head.push(Line::from(vec![
            Span::styled("type to narrow  ", theme::faint()),
            Span::styled(format!("› {filter}"), theme::accent().add_modifier(Modifier::BOLD)),
            Span::styled("▏", theme::accent()),
            Span::styled("     Esc back", theme::faint()),
        ]));
        head.push(Line::from(""));
    }
    let h = head.len() as u16;
    f.render_widget(Paragraph::new(head), Rect { height: h.min(inner.height), ..inner });
    let list = Rect { y: inner.y + h.min(inner.height), height: inner.height.saturating_sub(h), ..inner };
    let bold = theme::text().add_modifier(Modifier::BOLD);
    let row = |name: &str, rest: Vec<Span<'static>>| -> Line<'static> {
        let mut spans = vec![Span::styled(format!("  {name:<30}"), bold)];
        spans.extend(rest);
        Line::from(spans)
    };
    let lines: Vec<Line<'static>> = app
        .sync_rows()
        .into_iter()
        .map(|r| match r {
            SyncRow::Head(t) => Line::from(Span::styled(t, theme::heading())),
            SyncRow::Info(t, bad) => {
                Line::from(Span::styled(format!("  {t}"), if bad { theme::bad() } else { theme::dim() }))
            }
            SyncRow::SyncNow => {
                row("Sync now", vec![Span::styled("send what changed here, bring in the others'", theme::faint())])
            }
            SyncRow::Pause(true) => {
                row("Resume", vec![Span::styled("sync again; what changed meanwhile goes now", theme::faint())])
            }
            SyncRow::Pause(false) => {
                row("Pause", vec![Span::styled("nothing goes or comes on this computer meanwhile", theme::faint())])
            }
            SyncRow::Projects(0) => {
                row("Projects", vec![Span::styled("all go   Enter: keep some on this computer only", theme::faint())])
            }
            SyncRow::Projects(n) => row(
                "Projects",
                vec![
                    Span::styled(format!("{n} stay on this computer"), theme::accent()),
                    Span::styled("   Enter: choose", theme::faint()),
                ],
            ),
            SyncRow::History => row("All of it", vec![Span::styled("what sync did on this computer", theme::faint())]),
            SyncRow::Connect => row(
                "Connect",
                vec![Span::styled(
                    "GitHub, another git host, a cloud folder (OneDrive, Google Drive…), WebDAV",
                    theme::faint(),
                )],
            ),
            SyncRow::Transfer => row(
                "Move to another place",
                vec![Span::styled("any kind; copied first, checked, then the old place left", theme::faint())],
            ),
            SyncRow::Disconnect => {
                row("Disconnect", vec![Span::styled("stop syncing on this computer", theme::faint())])
            }
            SyncRow::Env(on) => row(
                ".env files (API keys)",
                vec![on_off(on), Span::styled("   never to a public repository", theme::faint())],
            ),
            SyncRow::Files(on) => row("Files kept with notes", vec![on_off(on)]),
            SyncRow::Limit(mb) => row(
                "File size limit",
                vec![
                    Span::styled(format!("{mb} MB a file"), theme::accent()),
                    Span::styled("   Enter: the next size", theme::faint()),
                ],
            ),
            SyncRow::BackupNow => row(
                "Back up now",
                vec![Span::styled("the whole memory in one zip, in a folder you choose", theme::faint())],
            ),
            SyncRow::Daily(on, folder) => row(
                "Every day",
                vec![
                    on_off(on),
                    Span::styled(
                        if on {
                            format!("   into {folder}, the last 7 kept")
                        } else {
                            "   a backup a day, by itself".into()
                        },
                        theme::faint(),
                    ),
                ],
            ),
            SyncRow::Restore => row(
                "Restore a backup",
                vec![Span::styled("the backups on this computer, or a zip you name", theme::faint())],
            ),
            SyncRow::Conflict(rel) => Line::from(vec![
                Span::styled(format!("  {} ", mark::WARN), theme::bad()),
                Span::styled(format!("{:<28}", data_name(&rel)), bold),
                Span::styled("Enter chooses what to keep", theme::bad()),
            ]),
            SyncRow::NewRepo => Line::from(vec![
                Span::styled("  + ", theme::accent().add_modifier(Modifier::BOLD)),
                Span::styled("A new private repository", bold),
                Span::styled("   paragma-memory, or a name you choose", theme::faint()),
            ]),
            SyncRow::Repo(r) => Line::from(vec![
                Span::styled(format!("  {} ", if r.own { mark::PROJECTS } else { mark::FILES }), theme::accent()),
                Span::styled(format!("{:<44}", fit(&r.full_name, 44)), theme::text()),
                Span::styled(
                    if r.private { "private" } else { "public" },
                    if r.private { theme::ok() } else { theme::bad() },
                ),
            ]),
        })
        .collect();
    let empty = if repos { "No repository matches what is typed." } else { "" };
    draw_list(f, app, list, Section::Sync, lines, empty);
}

/// A conflict copy's note, for people.
fn data_name(rel: &str) -> String {
    super::data::conflict_of(rel).unwrap_or_else(|| rel.to_string()).trim_end_matches(".md").to_string()
}

fn draw_setup(f: &mut Frame, app: &mut App, area: Rect) {
    let b = block("Setup: Paragma in your coding agents", app.focus == Focus::Main);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let bold = theme::text().add_modifier(Modifier::BOLD);
    let lines: Vec<Line<'static>> = app
        .setup
        .iter()
        .map(|r| match r {
            SetupRow::UpdateAll => Line::from(vec![
                Span::styled(format!(" {} ", mark::SETUP), theme::tile(false)),
                Span::styled("  Update everything to this version", bold),
                Span::styled(
                    "   the instructions, hooks and MCP servers pg set up; your own lines stay",
                    theme::faint(),
                ),
            ]),
            SetupRow::Head(t) => Line::from(Span::styled(*t, theme::heading())),
            SetupRow::Agent { name, found, installed, instructions, hooks, place, .. } => {
                let seen = if found.is_empty() {
                    if *installed { "found".to_string() } else { "not found".to_string() }
                } else {
                    found.join(", ")
                };
                let mut spans = vec![
                    Span::styled(format!("  {:<14}", name), bold),
                    Span::styled(
                        format!("{:<14}", fit(&seen, 13)),
                        if *installed { theme::dim() } else { theme::faint() },
                    ),
                    Span::styled("instructions ", theme::faint()),
                    on_off(*instructions),
                    Span::styled("   hooks ", theme::faint()),
                ];
                spans.push(match hooks {
                    Some(on) => on_off(*on),
                    None => Span::styled(" —  ", theme::faint()),
                });
                spans.push(Span::styled(format!("   {place}"), theme::faint()));
                Line::from(spans)
            }
            SetupRow::Mcp { name, on, .. } => Line::from(vec![
                Span::styled(format!("  {:<28}", name), bold),
                Span::styled("MCP server ", theme::faint()),
                on_off(*on),
            ]),
            SetupRow::Doctor => Line::from(vec![
                Span::styled(format!("  {:<28}", "Check this project"), bold),
                Span::styled("pg doctor: notes, code and indexes", theme::faint()),
            ]),
            SetupRow::AutoMode { mode } => Line::from(vec![
                Span::styled(format!("  {:<28}", "Autonomous mode"), bold),
                Span::styled(
                    match *mode {
                        "on" => "on",
                        "dry" => "dry: decides and logs, changes nothing",
                        _ => "off: pg works as before",
                    },
                    if *mode == "on" { theme::accent() } else { theme::dim() },
                ),
                Span::styled("   Enter: off, dry, on", theme::faint()),
            ]),
            SetupRow::AutoLayered { on } => Line::from(vec![
                Span::styled(format!("  {:<28}", "  Layered orchestration"), bold),
                Span::styled(
                    if *on {
                        "on: the jobs propose, an action reviewer approves before anything changes"
                    } else {
                        "off: one decision model decides and acts"
                    },
                    if *on { theme::accent() } else { theme::dim() },
                ),
                Span::styled("   Enter: on, off", theme::faint()),
            ]),
            SetupRow::AutoKey { set, provider, model } => Line::from(vec![
                Span::styled(format!("  {:<28}", format!("Key ({provider})")), bold),
                Span::styled(
                    if *set { format!("set · {model}") } else { "none: Enter to give it".into() },
                    theme::dim(),
                ),
            ]),
            SetupRow::AutoSource { name, about, on } => Line::from(vec![
                Span::styled(format!("  may see {:<20}", name), bold),
                on_off(*on),
                Span::styled(format!("   {about}"), theme::faint()),
            ]),
            SetupRow::AutoJob { name, about, on } => Line::from(vec![
                Span::styled(format!("  work: {:<22}", name), bold),
                on_off(*on),
                Span::styled(format!("   {about}"), theme::faint()),
            ]),
            SetupRow::AutoAsk { id, text } => Line::from(vec![
                Span::styled(format!("  asks p{id}  "), theme::accent()),
                Span::styled(fit(text, 90), theme::text()),
                Span::styled("   y / n", theme::faint()),
            ]),
            SetupRow::AutoStatus => Line::from(vec![
                Span::styled(format!("  {:<28}", "Status"), bold),
                Span::styled("what it did lately, its key tested", theme::faint()),
            ]),
        })
        .collect();
    let list = Rect { height: inner.height.saturating_sub(2), ..inner };
    draw_list(f, app, list, Section::Setup, lines, "Looking at your agents…");
    if inner.height > 3 {
        let about = Line::from(vec![
            Span::styled(format!("Paragma {}", env!("CARGO_PKG_VERSION")), theme::accent()),
            Span::styled(format!("   memory  {}", app.home.root.display()), theme::faint()),
        ]);
        let y = inner.y + inner.height - 1;
        f.render_widget(Paragraph::new(about), Rect { y, height: 1, ..inner });
    }
}

/// A button of a toolbar: its label, kept clickable; left out when it
/// does not fit before `end`.
fn button(f: &mut Frame, app: &mut App, x: &mut u16, y: u16, end: u16, label: &str, name: &str) {
    let text = format!(" {label} ");
    let w = text.chars().count() as u16;
    if *x + w > end {
        return;
    }
    let r = Rect { x: *x, y, width: w, height: 1 };
    let style = if app.hover.is_some_and(|(a, b)| r.contains((a, b).into())) {
        theme::key()
    } else if matches!(name, "save" | "notebook-new" | "notebook-open" | "edit") {
        theme::button_main()
    } else {
        theme::button()
    };
    f.render_widget(Span::styled(text, style), r);
    app.hits.push((r, Hit::Button(name.into())));
    *x += w + 1;
}

fn draw_editor(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(o) = app.open.as_ref() else { return };
    let title = format!(
        "{}{}{}{}   {} / {}",
        if o.reading { "Reading" } else { "Editing" },
        if o.ed.dirty { "  ● unsaved" } else { "" },
        if o.outside { format!("  {} changed outside", mark::WARN) } else { String::new() },
        if o.resolving.is_some() { "  · merging the other computer's version" } else { "" },
        o.project,
        o.rel.trim_end_matches(".md")
    );
    let reading = o.reading;
    let mut b = block(&title, true);
    if !reading && area.width >= 28 {
        let status = format!(" Ln {}  Col {} ", o.ed.cur.row + 1, o.ed.cur.col + 1);
        b = b.title_bottom(Line::from(Span::styled(status, theme::dim())).right_aligned());
    }
    let inner = b.inner(area);
    f.render_widget(b, area);
    // the toolbar
    let mut x = inner.x;
    let y = inner.y;
    let end = inner.x + inner.width;
    if inner.height == 0 {
        return;
    }
    if reading {
        button(f, app, &mut x, y, end, "Edit  e", "edit");
        button(f, app, &mut x, y, end, "Close  Esc", "close");
    } else {
        button(f, app, &mut x, y, end, "Save ^S", "save");
        button(f, app, &mut x, y, end, "Read ^P", "read");
        button(f, app, &mut x, y, end, "Find ^F", "find");
        button(f, app, &mut x, y, end, "Date ^D", "date");
        button(f, app, &mut x, y, end, "Table ^T", "table");
        button(f, app, &mut x, y, end, "To-do ^⏎", "todo");
        button(f, app, &mut x, y, end, "Attach ^O", "attach");
    }
    let Some(o) = app.open.as_mut() else { return };
    let finding = o.find.is_some();
    // line numbers beside the text when writing, as wide as the last one
    let gutter = if reading || inner.width < 30 { 0 } else { (o.ed.lines.len().to_string().len() + 2) as u16 };
    let gutter_area = Rect {
        x: inner.x,
        y: inner.y + 2,
        width: gutter,
        height: inner.height.saturating_sub(if finding { 3 } else { 2 }),
    };
    let text_area = Rect {
        x: inner.x + gutter,
        y: inner.y + 2,
        width: inner.width.saturating_sub(gutter),
        height: inner.height.saturating_sub(if finding { 3 } else { 2 }),
    };
    app.ed_area = text_area;
    app.hits.push((text_area, Hit::Editor));
    let Some(o) = app.open.as_mut() else { return };
    if reading {
        let width = text_area.width.saturating_sub(1);
        if o.ed.page.as_ref().is_none_or(|page| page.width != width) {
            let body = o.ed.text();
            o.ed.page = Some(markdown::Page::new(width, &body, markdown::render(&body)));
        }
        if let Some(page) = &o.ed.page {
            page.paint(f, text_area, &mut o.ed.scroll);
        }
        return;
    }
    let width = text_area.width as usize;
    let height = text_area.height as usize;
    let rows = o.ed.rows(width);
    o.ed.follow(&rows, height);
    let sel = o.ed.selection();
    let mut fenced = false;
    let mut fence_at: Vec<bool> = Vec::with_capacity(o.ed.lines.len());
    for l in &o.ed.lines {
        fence_at.push(fenced);
        if l.trim_start().starts_with("```") {
            fenced = !fenced;
        }
    }
    let cur_row = o.ed.cur.row;
    for (vi, (r, a, b)) in rows.iter().enumerate().skip(o.ed.scroll).take(height) {
        let y = text_area.y + (vi - o.ed.scroll) as u16;
        // the line the cursor is on, shaded; its number lit
        if *r == cur_row {
            f.render_widget(
                Block::default().style(Style::default().bg(theme::hover_bg())),
                Rect { x: gutter_area.x, y, width: gutter + text_area.width, height: 1 },
            );
        }
        if gutter > 0 {
            let first_of_line = *a == 0;
            let n = if first_of_line {
                format!("{:>w$} ", r + 1, w = gutter as usize - 2)
            } else {
                " ".repeat(gutter as usize - 1)
            };
            let style = if *r == cur_row { theme::accent().bg(theme::hover_bg()) } else { theme::faint() };
            f.render_widget(Span::styled(n, style), Rect { x: gutter_area.x, y, width: gutter, height: 1 });
        }
        let line = &o.ed.lines[*r];
        // Borrow each slice of a wrapped line. A very long logical line
        // must not allocate a full character array per visible row.
        let positions = |col| super::editor::byte(line, col);
        let left = positions(*a);
        let right = positions(*b);
        let base = markdown::edit_style(line, fence_at[*r]);
        let spans: Vec<Span> = match sel {
            Some((s, e)) if *r >= s.row && *r <= e.row => {
                let from = if *r == s.row { s.col.max(*a).min(*b) } else { *a };
                let to = if *r == e.row { e.col.max(*a).min(*b) } else { *b };
                let (from, to) = (positions(from), positions(to));
                let pre = &line[left..from];
                let mid = &line[from..to];
                let post = &line[to..right];
                // a selected line end shows as one cell
                let mid = if mid.is_empty() && *r != e.row && right == line.len() { " " } else { mid };
                vec![Span::styled(pre, base), Span::styled(mid, theme::selected()), Span::styled(post, base)]
            }
            _ => vec![Span::styled(&line[left..right], base)],
        };
        let line = Line::from(spans);
        f.render_widget(line, Rect { x: text_area.x, y, width: text_area.width, height: 1 });
    }
    let (cr, cc) = o.ed.cursor_row(&rows);
    if !finding && width > 0 && cr >= o.ed.scroll && cr < o.ed.scroll + height {
        let cc = cc.min(width - 1);
        f.set_cursor_position((text_area.x + cc as u16, text_area.y + (cr - o.ed.scroll) as u16));
        // the notes a [[link]] can go to
        if !o.links.is_empty() {
            let w =
                (o.links.iter().map(|l| l.chars().count()).max().unwrap_or(10).min(50) as u16 + 4).min(text_area.width);
            let x = (text_area.x + cc as u16).min(text_area.x + text_area.width.saturating_sub(w));
            // below the line, or above it when there is more room there: a
            // list not seen would still take the Enter
            let line = (cr - o.ed.scroll) as u16;
            let (above, below) = (line, text_area.height.saturating_sub(line + 1));
            let want = o.links.len() as u16 + 2;
            let (y, h) = if below >= want || below >= above {
                (text_area.y + line + 1, want.min(below))
            } else {
                let h = want.min(above);
                (text_area.y + line - h, h)
            };
            let r = Rect { x, y, width: w, height: h };
            f.render_widget(Clear, r);
            let lines: Vec<Line> = o
                .links
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    Line::from(Span::styled(l.clone(), if i == o.link_cur { theme::chosen() } else { theme::text() }))
                })
                .collect();
            f.render_widget(Paragraph::new(lines).block(block("link", true)), r);
        }
    }
    if let Some(q) = &o.find {
        let y = inner.y + inner.height.saturating_sub(1);
        let r = Rect { x: inner.x, y, width: inner.width, height: 1 };
        let line = Line::from(vec![
            Span::styled(" Find ", theme::button_main()),
            Span::styled(format!(" {q}"), theme::text()),
            Span::styled("   Enter next · Shift+Enter before · Esc close", theme::faint()),
        ]);
        f.render_widget(Paragraph::new(line), r);
        if inner.width > 0 {
            let w = 7 + Span::raw(q.as_str()).width();
            f.set_cursor_position((inner.x + w.min(usize::from(inner.width - 1)) as u16, y));
        }
    }
}

/// Keys and what they do, as the bottom line shows them: the key lit, its
/// words quiet, a dot between them; no boxes.
fn keys<'a>(pairs: &[(&'a str, &'a str)]) -> Vec<Span<'a>> {
    let mut out = vec![Span::raw(" ")];
    for (i, (k, what)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push(Span::styled("  ·  ", theme::faint()));
        }
        out.push(Span::styled(k.to_string(), theme::accent().add_modifier(Modifier::BOLD)));
        out.push(Span::styled(format!(" {what}"), theme::dim()));
    }
    out
}

fn draw_footer(f: &mut Frame, app: &mut App, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if let (Some(from), Some(over)) = (app.drag_from, app.drag_over)
        && let (Some(a), Some(b)) = (app.tree.get(from), app.tree.get(over))
    {
        let to = if b.folder { b.rel.clone() } else { super::app::parent(&b.rel) };
        let to = if to.is_empty() { "the top".to_string() } else { to };
        let line = Line::from(vec![
            Span::styled(" moving ", theme::button_main()),
            Span::styled(format!(" {} → {to}   (let go to move it)", a.rel.trim_end_matches(".md")), theme::accent()),
        ]);
        f.render_widget(Paragraph::new(line), area);
        return;
    }
    if let Some((text, bad, at)) = &app.status
        && at.elapsed().as_secs() < 8
    {
        let style = if *bad { theme::bad() } else { theme::ok() };
        f.render_widget(Paragraph::new(Span::styled(format!(" {text}"), style)), area);
        return;
    }
    let hint: Vec<(&str, &str)> = if app.open.as_ref().is_some_and(|o| o.reading) {
        vec![("e", "edit"), ("↑↓", "scroll"), ("^G", "library"), ("Esc", "close"), ("Ctrl+PgDn", "next tab")]
    } else if app.open.is_some() {
        vec![
            ("^S", "save"),
            ("^G", "library"),
            ("^B", "focus"),
            ("^N", "new"),
            ("Esc", "close"),
            ("^Z", "undo"),
            ("^C ^X ^V", "copy cut paste"),
            ("Tab", "next cell"),
            ("[[", "link"),
            ("^K", "commands"),
        ]
    } else {
        match app.section {
            Section::Home => {
                vec![("Enter", "open"), ("n", "new note"), ("Ctrl+K", "commands"), ("/", "search"), ("q", "quit")]
            }
            Section::Projects => {
                vec![("Enter", "open"), ("n", "new project"), ("/", "search"), ("Tab", "sections"), ("q", "quit")]
            }
            Section::Notes => vec![
                ("Enter", "edit"),
                ("→", "read"),
                ("l", "links"),
                ("n", "new note"),
                ("N", "folder"),
                ("r", "rename/move"),
                ("a", "keep a file"),
                ("d", "archive"),
                ("drag", "move"),
            ],
            Section::Plan => vec![
                ("Space", "done / open"),
                ("a", "add step"),
                ("e", "edit"),
                ("l", "later"),
                ("d", "drop"),
                ("Enter", "answer a question"),
            ],
            Section::Files => {
                vec![
                    ("Enter", "preview"),
                    ("i", "details"),
                    ("p", "part"),
                    ("f", "find file"),
                    ("u", "edit line"),
                    ("r", "move"),
                    ("e", "title"),
                    ("a", "add"),
                ]
            }
            Section::Agents => vec![("Enter", "what it did"), ("t", "tell them all"), ("F5", "refresh")],
            Section::Activity => {
                vec![("Enter", "details"), ("w", "agent writes"), ("F5", "refresh")]
            }
            Section::Sync if matches!(app.sync_view, SyncView::Repos { .. }) => {
                vec![("type", "narrow"), ("Enter", "choose"), ("Esc", "back")]
            }
            Section::User => {
                vec![("Enter", "open / filter"), ("/", "find"), ("n", "add"), ("r", "display name"), ("a", "all")]
            }
            Section::Sync => vec![("Enter", "do it")],
            Section::Setup => vec![("Enter", "set up / update"), ("h", "hooks on/off"), ("m", "MCP on/off")],
        }
    };
    // Keep entire shortcuts visible instead of cutting a key off in the
    // middle. Leave room for the always-available help button.
    let mut used = 1usize;
    let room = area.width as usize - if area.width >= 34 { 10 } else { 0 };
    let mut count = 0;
    for (k, what) in &hint {
        let next = used + if count == 0 { 0 } else { 5 } + Span::raw(*k).width() + 1 + Span::raw(*what).width();
        if next > room {
            break;
        }
        used = next;
        count += 1;
    }
    let hint = &hint[..count];
    f.render_widget(Line::from(keys(hint)), area);
    // at the right: what works everywhere, each a button
    let global: [(&str, &str, &str); 3] =
        [("Ctrl+K", "commands", "palette"), ("/", "search", "search"), ("?", "keys", "help")];
    let used = used as u16;
    let mut x = area.x + area.width;
    for (k, what, button) in global.iter().rev().filter(|(k, _, _)| !hint.iter().any(|(h, _)| h == k)) {
        let spans = vec![
            Span::styled(k.to_string(), theme::accent().add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {what}  "), theme::faint()),
        ];
        let w = spans.iter().map(|s| s.content.chars().count() as u16).sum::<u16>();
        if x < area.x + used + w + 2 {
            break;
        }
        x -= w;
        let r = Rect { x, y: area.y, width: w, height: 1 };
        f.render_widget(Line::from(spans), r);
        app.hits.push((r, Hit::Button(button.to_string())));
    }
}

/// Text in lines of at most `width` characters, broken between words (a
/// longer word, a path, inside it).
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        while let Some((cut, _)) = line.char_indices().nth(width.max(1)) {
            let rest = line.split_off(cut);
            out.push(std::mem::replace(&mut line, rest));
        }
    }
    out.push(line);
    out
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(4));
    let h = h.min(area.height.saturating_sub(2));
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

/// The buttons of a window, on its last line; the first one lit.
fn buttons(f: &mut Frame, app: &mut App, inner: Rect, labels: &[String], cur: usize) {
    if inner.height == 0 {
        return;
    }
    let y = inner.y + inner.height - 1;
    let mut x = inner.x + 1;
    for (i, label) in labels.iter().enumerate() {
        let w = label.chars().count() as u16;
        if x + w > inner.x + inner.width {
            break;
        }
        let rr = Rect { x, y, width: w, height: 1 };
        let style = if i == cur { theme::button_main() } else { theme::button() };
        f.render_widget(Paragraph::new(Span::styled(label.clone(), style)), rr);
        app.hits.push((rr, Hit::ModalButton(i)));
        x += w + 2;
    }
}

fn draw_modal(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(m) = app.modal.clone() else { return };
    match m {
        Modal::Input { title, text, ask } => {
            let text = if matches!(ask, super::app::Ask::DavPassword | super::app::Ask::AutoKey) {
                "•".repeat(text.chars().count())
            } else {
                text
            };
            let r = centered(area, 76, 5);
            f.render_widget(Clear, r);
            let b = block(&title, true);
            let inner = b.inner(r);
            f.render_widget(b, r);
            // Input is end-edited, so show its tail and keep the cursor inside
            // narrow windows. File contents are data, not terminal controls.
            let printable = super::file_actions::visible(&text, usize::MAX);
            let width = inner.width.saturating_sub(4) as usize;
            let mut shown = 0;
            let mut start = printable.len();
            for (i, ch) in printable.char_indices().rev() {
                let mut bytes = [0; 4];
                let cells = Span::raw(&*ch.encode_utf8(&mut bytes)).width();
                if shown + cells > width {
                    break;
                }
                shown += cells;
                start = i;
            }
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!(" {} ", mark::BAR), theme::accent().add_modifier(Modifier::BOLD)),
                    Span::styled(&printable[start..], theme::text()),
                ])),
                Rect { height: 1, ..inner },
            );
            f.render_widget(
                Paragraph::new(Span::styled(" Enter ok · Esc cancel · Ctrl+V paste", theme::faint())),
                Rect { y: inner.y + 2.min(inner.height.saturating_sub(1)), height: 1, ..inner },
            );
            if !inner.is_empty() {
                f.set_cursor_position((inner.x + (3 + shown as u16).min(inner.width - 1), inner.y));
            }
        }
        Modal::Confirm { title, lines, .. } => {
            let r = centered(area, 76, lines.len() as u16 + 5);
            f.render_widget(Clear, r);
            let b = block(&title, true);
            let inner = b.inner(r);
            f.render_widget(b, r);
            // Scroll by source line instead of clipping later inputs in a large
            // batch. The last entry can always become the first visible one.
            app.message_scroll = app.message_scroll.min(lines.len().saturating_sub(1));
            let body: Vec<Line> = lines
                .iter()
                .skip(app.message_scroll)
                .map(|l| Line::from(Span::styled(format!(" {l}"), theme::dim())))
                .collect();
            f.render_widget(
                Paragraph::new(body).wrap(Wrap { trim: false }),
                Rect { height: inner.height.saturating_sub(1), ..inner },
            );
            buttons(f, app, inner, &[" Yes  y ".to_string(), " No  n ".to_string()], 0);
        }
        Modal::Choose { title, lines, options, cur } => {
            let h = lines.len() as u16 + options.len() as u16 + 4;
            let r = centered(area, 80, h);
            f.render_widget(Clear, r);
            let b = block(&title, true);
            let inner = b.inner(r);
            f.render_widget(b, r);
            let body: Vec<Line> =
                lines.iter().map(|l| Line::from(Span::styled(format!(" {l}"), theme::dim()))).collect();
            let bh = (lines.len() as u16).min(inner.height);
            f.render_widget(Paragraph::new(body).wrap(Wrap { trim: false }), Rect { height: bh, ..inner });
            // the ways to go on, one a line, numbered
            for (i, (label, _)) in options.iter().enumerate() {
                let y = inner.y + bh + 1 + i as u16;
                if y >= inner.y + inner.height {
                    break;
                }
                let rr = Rect { x: inner.x + 1, y, width: inner.width.saturating_sub(2), height: 1 };
                let text = format!(" {} {}  {label} ", if i == cur { mark::BAR } else { " " }, i + 1);
                let style = if i == cur { theme::chosen() } else { theme::text() };
                f.render_widget(Paragraph::new(Span::styled(text, style)), rr);
                app.hits.push((rr, Hit::ModalButton(i)));
            }
        }
        Modal::Folders(p) => folders(f, app, area, &p),
        Modal::Changed { .. } => {
            let r = centered(area, 80, 8);
            f.render_widget(Clear, r);
            let b = block("This note was changed outside meanwhile", true);
            let inner = b.inner(r);
            f.render_widget(b, r);
            let lines = vec![
                Line::from(Span::styled(
                    " An agent (or another window) changed it since you opened it.",
                    theme::warn(),
                )),
                Line::from(Span::styled(
                    " Merge keeps both changes; where both changed the same lines, they are marked.",
                    theme::dim(),
                )),
            ];
            f.render_widget(Paragraph::new(lines), Rect { height: 2.min(inner.height), ..inner });
            let labels: Vec<String> = [" Merge  m ", " Reload theirs  r ", " Keep mine  k ", " Cancel  Esc "]
                .iter()
                .map(|s| s.to_string())
                .collect();
            buttons(f, app, inner, &labels, 0);
        }
        Modal::Palette { text, items, cur } => {
            let rows: Vec<(String, String, bool)> = items
                .iter()
                .map(|i| (i.label.clone(), i.hint.clone(), matches!(i.act, super::app::PAct::Note(_))))
                .collect();
            finder(
                f,
                app,
                area,
                "Quick open · commands, projects and notes",
                &text,
                &rows,
                cur,
                "↑↓ choose · Enter do it · Esc close",
            );
        }
        Modal::Search { text, results, cur, note } => {
            // what the note says first, where it is after it (once)
            let rows: Vec<(String, String, bool)> = results
                .iter()
                .map(|r| {
                    let id = r.tag.split_whitespace().next().unwrap_or("");
                    let folder = r.path.rsplit_once('/').map(|(f, _)| f).unwrap_or(&r.path);
                    let text = if r.snippet.is_empty() { r.path.clone() } else { r.snippet.clone() };
                    (text, format!("{id} · {folder}"), true)
                })
                .collect();
            finder(f, app, area, "Search the memory", &text, &rows, cur, &note);
        }
        Modal::Message { title, lines } => {
            // as wide as the window lets it be, the text broken between words
            let w = area.width.saturating_sub(4).min(110);
            let room = (w as usize).saturating_sub(4).max(10);
            let body: Vec<Line> = lines
                .iter()
                .flat_map(|l| wrap_words(l, room))
                .map(|l| Line::from(Span::styled(format!(" {l}"), theme::text())))
                .collect();
            let r = centered(area, w, body.len().saturating_add(4).min(u16::MAX as usize) as u16);
            f.render_widget(Clear, r);
            let b = block(&title, true);
            let mut inner = b.inner(r);
            f.render_widget(b, r);
            if inner.height >= 2 {
                inner.height -= 1;
                let footer = Rect { y: inner.bottom(), height: 1, ..inner };
                let hint = if body.len() > inner.height as usize {
                    " ↑↓ scroll · c copy all · Esc close"
                } else {
                    " c copy · Esc close"
                };
                f.render_widget(Line::from(Span::styled(hint, theme::faint())), footer);
            }
            app.message_scroll = app.message_scroll.min(body.len().saturating_sub(inner.height as usize));
            for (i, line) in body.iter().skip(app.message_scroll).take(inner.height as usize).enumerate() {
                f.render_widget(line, Rect { y: inner.y + i as u16, height: 1, ..inner });
            }
        }
        Modal::Help => {
            let rows: Vec<(&str, &str)> = vec![
                ("Ctrl+K", "commands and notes: type a part of the name"),
                ("/", "search the memory as you type"),
                ("1 … 9", "a section: Home, Projects, Notes, Plan, Files, Agents, Activity, Sync, Setup"),
                ("Tab", "between the sections and the list"),
                ("Enter / double click", "open, choose"),
                ("Esc", "back;  q quits"),
                ("drag, drop", "a note onto a folder moves it; a file dropped on the window is kept with a note"),
                ("", ""),
                ("Notes open", ""),
                ("Ctrl+G, Ctrl+B", "browse without closing; hide / show library on wide screens"),
                ("Ctrl+N, l", "create a note; in Notes, follow a link or backlink"),
                ("Files: Enter, p, i", "local preview, named part, or file details; opening never runs the file"),
                ("Files: u", "edit a supported text line, review and confirm; older revisions stay readable"),
                ("Files: f", "find files by scoped metadata; no file is opened or extracted"),
                ("Files: e, d, t", "review a title, description or tags; the original is unchanged"),
                ("Files: r, g, a", "rename/move within this project, go to the owning note or attach"),
                ("Activity: w, r", "review agent writes; copy a release draft from completed steps"),
                ("Ctrl+PgDn / PgUp", "the next / last tab;  Ctrl+W closes one;  a section shown keeps them open"),
                ("Ctrl+S", "save (when an agent changed the note meanwhile: merge, reload or keep yours)"),
                ("Ctrl+Z / Ctrl+Y", "undo / redo"),
                ("Ctrl+C / X / V", "copy / cut / paste (the whole line when nothing is selected)"),
                ("Shift+arrows, mouse", "select;  Ctrl+arrows: word by word;  Ctrl+A: all"),
                ("Ctrl+F, F3", "find, the next one"),
                ("Ctrl+D, Ctrl+T", "today's date;  a table (Tab goes to the next cell)"),
                ("Ctrl+Enter (Alt+X)", "a to-do ticked or opened"),
                ("[[", "a link to another note: its name offered"),
                ("Ctrl+O, Ctrl+P", "keep a file with this note;  read it formatted"),
            ];
            // as wide as the window lets it be; a long line goes on below
            // its key, under its own words
            let w = area.width.saturating_sub(4).min(112);
            let room = (w as usize).saturating_sub(2 + 23).max(10);
            let mut lines: Vec<Line> = Vec::new();
            for (k, v) in rows {
                if v.is_empty() {
                    lines.push(Line::from(Span::styled(format!(" {k}"), theme::heading())));
                    continue;
                }
                for (i, part) in wrap_words(v, room).into_iter().enumerate() {
                    let key = if i == 0 { format!(" {k:<22}") } else { " ".repeat(23) };
                    lines.push(Line::from(vec![Span::styled(key, theme::accent()), Span::styled(part, theme::text())]));
                }
            }
            let r = centered(area, w, lines.len() as u16 + 2);
            f.render_widget(Clear, r);
            let b = block("Keys", true);
            let inner = b.inner(r);
            f.render_widget(b, r);
            f.render_widget(Paragraph::new(lines), inner);
        }
    }
}

/// A window with a line to type in and what matches below it.
#[allow(clippy::too_many_arguments)]
fn finder(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    title: &str,
    text: &str,
    rows: &[(String, String, bool)],
    cur: usize,
    note: &str,
) {
    // as tall as what is found, between 8 rows and the window's height
    let h = (rows.len() as u16 + 5).max(8).min(area.height.saturating_sub(4).max(3));
    let r = centered(area, area.width.saturating_sub(6).min(120), h);
    f.render_widget(Clear, r);
    let b = block(title, true);
    let inner = b.inner(r);
    f.render_widget(b, r);
    if inner.height == 0 {
        return;
    }
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!(" {} ", mark::BAR), theme::accent().add_modifier(Modifier::BOLD)),
            Span::styled(text.to_string(), theme::text().add_modifier(Modifier::BOLD)),
        ])),
        Rect { height: 1, ..inner },
    );
    if !inner.is_empty() {
        f.set_cursor_position((
            inner.x + (3usize + Span::raw(text).width()).min(usize::from(inner.width - 1)) as u16,
            inner.y,
        ));
    }
    if inner.height < 3 {
        return;
    }
    f.render_widget(
        Paragraph::new(Span::styled("─".repeat(inner.width as usize), Style::default().fg(theme::frame()))),
        Rect { y: inner.y + 1, height: 1, ..inner },
    );
    let list = Rect { y: inner.y + 2, height: inner.height.saturating_sub(3), ..inner };
    let top = cur.saturating_sub(list.height.saturating_sub(1) as usize);
    for (i, (label, hint, note_like)) in rows.iter().enumerate().skip(top).take(list.height as usize) {
        let y = list.y + (i - top) as u16;
        let rr = Rect { y, height: 1, ..list };
        let lw = (label.chars().count() + 4).min(list.width as usize * 3 / 4);
        let icon = if *note_like { mark::NOTE } else { mark::BAR };
        let line = Line::from(vec![
            Span::styled(if i == cur { format!(" {} ", mark::BAR) } else { format!(" {icon} ") }, theme::accent()),
            Span::styled(fit(label, lw), theme::text().add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {hint}"), theme::faint()),
        ]);
        let line = if i == cur {
            Line::from(line.spans.into_iter().map(|s| s.style(theme::chosen())).collect::<Vec<_>>())
        } else {
            line
        };
        f.render_widget(Paragraph::new(line), rr);
        app.hits.push((rr, Hit::Row(i)));
    }
    let y = inner.y + inner.height - 1;
    f.render_widget(Paragraph::new(Span::styled(format!(" {note}"), theme::faint())), Rect { y, height: 1, ..inner });
}

/// The folder picker: where it is and what that holds, then the ways on:
/// here, a new folder, up, and the folders in it.
fn folders(f: &mut Frame, app: &mut App, area: Rect, p: &super::folders::Picker) {
    use super::folders::Row;
    use crate::sync::browse::Holds;
    let rows = p.rows();
    let h = (rows.len() as u16 + 6).max(10).min(area.height.saturating_sub(4).max(3));
    let r = centered(area, 100, h);
    f.render_widget(Clear, r);
    let title = if app.pending.moving {
        "Move the memory to: choose its folder"
    } else {
        "Keep the memory in: choose its folder"
    };
    let b = block(title, true);
    let inner = b.inner(r);
    f.render_widget(b, r);
    if inner.height < 4 {
        return;
    }
    let state = if !p.error.is_empty() {
        theme::bad()
    } else {
        match p.holds {
            Holds::Nothing => theme::ok(),
            Holds::Memory(_) => theme::accent(),
            Holds::Other => theme::warn(),
        }
    };
    f.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                format!(" {}", fit(&p.shown(), (inner.width as usize).saturating_sub(2))),
                theme::text().add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(format!(" {}", fit(&p.said(), (inner.width as usize).saturating_sub(2))), state)),
        ]),
        Rect { height: 2, ..inner },
    );
    let list = Rect { y: inner.y + 3, height: inner.height.saturating_sub(4), ..inner };
    let top = p.cur.saturating_sub(list.height.saturating_sub(1) as usize);
    for (i, row) in rows.iter().enumerate().skip(top).take(list.height as usize) {
        let rr = Rect { y: list.y + (i - top) as u16, height: 1, ..list };
        let (icon, label, style) = match row {
            Row::Here => (mark::BAR, "Put the memory here".to_string(), theme::accent().add_modifier(Modifier::BOLD)),
            Row::New => ("+", "A new folder here".to_string(), theme::text()),
            Row::Up => ("..", "Up".to_string(), theme::dim()),
            Row::Dir(d) => (mark::FOLDER, d.clone(), theme::text()),
        };
        let line = format!(" {icon} {}", fit(&label, (list.width as usize).saturating_sub(4)));
        let style = if i == p.cur { theme::chosen() } else { style };
        f.render_widget(Paragraph::new(Span::styled(line, style)), rr);
        app.hits.push((rr, Hit::ModalButton(i)));
    }
    let y = inner.y + inner.height - 1;
    f.render_widget(
        Paragraph::new(Span::styled(
            " ↑↓ choose · Enter open or choose · ← up · n a new folder · Esc cancel",
            theme::faint(),
        )),
        Rect { y, height: 1, ..inner },
    );
}

/// Fit the label into terminal cells, without splitting a grapheme.
fn ellipsis(s: &str, w: usize) -> String {
    if w == 0 {
        return String::new();
    }
    let span = Span::raw(s);
    if span.width() <= w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut cells = 0;
    for g in span.styled_graphemes(Style::default()) {
        cells += Span::raw(g.symbol).width();
        if cells >= w {
            break;
        }
        out.push_str(g.symbol);
    }
    out.push('…');
    out
}

/// The edge between two panes, for the mouse to drag (the two frame lines
/// that meet there); pushed last, so it is found before the panes' rows.
fn split_edge(app: &mut App, which: super::app::Split, area: Rect, right_x: u16) {
    app.split_areas.push((which, area));
    let r = Rect { x: right_x.saturating_sub(1), y: area.y, width: 2, height: area.height };
    app.split_edges.push((which, r));
}

/// A line cut to `w` characters: what does not fit ends in an ellipsis
/// (a terminal would cut it with no sign that there is more).
fn cut_line(line: Line<'static>, w: usize) -> Line<'static> {
    let total: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
    if total <= w || w == 0 {
        return line;
    }
    let style = line.style;
    let mut left = w.saturating_sub(1);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut last = Style::default();
    for sp in line.spans {
        if left == 0 {
            break;
        }
        let n = sp.content.chars().count();
        last = sp.style;
        if n <= left {
            left -= n;
            spans.push(sp);
        } else {
            let part: String = sp.content.chars().take(left).collect();
            spans.push(Span::styled(part.trim_end().to_string(), sp.style));
            left = 0;
        }
    }
    spans.push(Span::styled("…", last));
    Line::from(spans).style(style)
}

fn fit(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n <= w {
        return format!("{s}{}", " ".repeat(w - n));
    }
    let mut out: String = s.chars().take(w.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/ui/draw.rs"]
mod tests;
