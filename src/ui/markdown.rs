//! A note as it reads: headings, bold, code, links, to-dos and tables
//! drawn for the screen. The text stays Markdown; only the view changes.

use super::theme;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

/// Spans of a line of text: **bold**, *italic*, `code`, [[links]], [t](u).
pub fn inline(text: &str) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut buf = String::new();
    let flush = |buf: &mut String, out: &mut Vec<Span<'static>>| {
        if !buf.is_empty() {
            out.push(Span::styled(std::mem::take(buf), theme::text()));
        }
    };
    let find = |from: usize, pat: &[char]| -> Option<usize> {
        (from..chars.len().saturating_sub(pat.len() - 1)).find(|&i| chars[i..].starts_with(pat))
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '`'
            && let Some(e) = find(i + 1, &['`'])
        {
            flush(&mut buf, &mut out);
            out.push(Span::styled(chars[i + 1..e].iter().collect::<String>(), theme::code()));
            i = e + 1;
            continue;
        }
        if c == '*'
            && chars.get(i + 1) == Some(&'*')
            && let Some(e) = find(i + 2, &['*', '*'])
        {
            flush(&mut buf, &mut out);
            out.push(Span::styled(
                chars[i + 2..e].iter().collect::<String>(),
                theme::text().add_modifier(Modifier::BOLD),
            ));
            i = e + 2;
            continue;
        }
        if (c == '*' || c == '_')
            && chars.get(i + 1).is_some_and(|n| !n.is_whitespace())
            // an underscore in a name (order_id) is a letter of it
            && (c == '*' || i == 0 || !chars[i - 1].is_alphanumeric())
            && let Some(e) = (i + 2..chars.len()).find(|&e| {
                chars[e] == c
                    && !chars[e - 1].is_whitespace()
                    && (c == '*' || chars.get(e + 1).is_none_or(|n| !n.is_alphanumeric()))
            })
        {
            flush(&mut buf, &mut out);
            out.push(Span::styled(
                chars[i + 1..e].iter().collect::<String>(),
                theme::text().add_modifier(Modifier::ITALIC),
            ));
            i = e + 1;
            continue;
        }
        if c == '['
            && chars.get(i + 1) == Some(&'[')
            && let Some(e) = find(i + 2, &[']', ']'])
        {
            flush(&mut buf, &mut out);
            let link = chars[i + 2..e].iter().collect::<String>();
            let label = link.split_once('|').map(|(_, title)| title).filter(|t| !t.is_empty()).unwrap_or(&link);
            out.push(Span::styled(label.to_string(), theme::link()));
            i = e + 2;
            continue;
        }
        if c == '['
            && let Some(close) = find(i + 1, &[']', '('])
            && let Some(end) = find(close + 2, &[')'])
        {
            flush(&mut buf, &mut out);
            out.push(Span::styled(chars[i + 1..close].iter().collect::<String>(), theme::link()));
            i = end + 1;
            continue;
        }
        buf.push(c);
        i += 1;
    }
    flush(&mut buf, &mut out);
    out
}

/// The note's body as lines to show.
pub fn render(body: &str) -> Vec<Line<'static>> {
    let lines: Vec<&str> = body.lines().collect();
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut fenced = false;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        if t.starts_with("```") {
            fenced = !fenced;
            out.push(Line::from(Span::styled("  ─────", theme::dim())));
            i += 1;
            continue;
        }
        if fenced {
            out.push(Line::from(Span::styled(format!("  {line}"), theme::code())));
            i += 1;
            continue;
        }
        // a table: its rows lined up
        if t.starts_with('|') {
            let mut j = i;
            while j < lines.len() && lines[j].trim_start().starts_with('|') {
                j += 1;
            }
            let block = lines[i..j].join("\n");
            match crate::project::items::table(&block, None) {
                Some(table) => {
                    let rendered = crate::project::items::render(&table);
                    for (k, r) in rendered.iter().enumerate() {
                        let style = if k == 0 {
                            theme::text().add_modifier(Modifier::BOLD)
                        } else if k == 1 {
                            theme::dim()
                        } else {
                            theme::text()
                        };
                        let r = if k == 1 { r.replace('-', "─").replace('|', "┼") } else { r.replace('|', "│") };
                        out.push(Line::from(Span::styled(r, style)));
                    }
                }
                None => {
                    for l in &lines[i..j] {
                        out.push(Line::from(Span::styled(l.to_string(), theme::text())));
                    }
                }
            }
            i = j;
            continue;
        }
        let level = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&level) && t[level..].starts_with(' ') {
            let text = t[level..].trim().to_string();
            let style = match level {
                1 => theme::accent().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                2 => theme::accent().add_modifier(Modifier::BOLD),
                _ => theme::text().add_modifier(Modifier::BOLD),
            };
            if !out.is_empty() && level <= 2 {
                out.push(Line::from(""));
            }
            out.push(Line::from(Span::styled(text, style)));
            i += 1;
            continue;
        }
        let indent = " ".repeat(line.len() - t.len());
        let mut spans: Vec<Span<'static>> = vec![Span::raw(indent)];
        if let Some(rest) = t.strip_prefix("- [ ] ") {
            spans.push(Span::styled(format!("{} ", theme::mark::TODO), theme::accent()));
            spans.extend(inline(rest));
        } else if let Some(rest) = t.strip_prefix("- [x] ").or_else(|| t.strip_prefix("- [X] ")) {
            spans.push(Span::styled(format!("{} ", theme::mark::DONE), theme::ok()));
            spans.extend(inline(rest).into_iter().map(|s| s.style(theme::dim().add_modifier(Modifier::CROSSED_OUT))));
        } else if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            spans.push(Span::styled("• ", theme::accent()));
            spans.extend(inline(rest));
        } else if let Some(rest) = t.strip_prefix("> ") {
            spans.push(Span::styled("▍ ", theme::dim()));
            spans.extend(inline(rest).into_iter().map(|s| s.style(theme::dim())));
        } else {
            spans.extend(inline(t));
        }
        out.push(Line::from(spans));
        i += 1;
    }
    out
}

/// A line of the editor, colored lightly by what it is (the text stays as
/// it is written).
pub fn edit_style(line: &str, fenced: bool) -> Style {
    let t = line.trim_start();
    if fenced || t.starts_with("```") {
        return theme::code();
    }
    if t.starts_with('#') {
        return theme::accent().add_modifier(Modifier::BOLD);
    }
    if t.starts_with("- [x]") || t.starts_with("- [X]") {
        return theme::dim();
    }
    if t.starts_with('|') {
        return theme::text();
    }
    if t.starts_with('>') {
        return theme::dim();
    }
    theme::text()
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/ui/markdown.rs"]
mod tests;

/// Wrap once per note/width, then paint only the visible rows. Counting
/// logical lines instead makes the end of long, wrapped notes unreachable.
#[derive(Clone, Debug)]
pub struct Page {
    pub width: u16,
    pub words: usize,
    rows: Vec<Line<'static>>,
}

impl Page {
    pub fn new(width: u16, body: &str, lines: Vec<Line<'static>>) -> Self {
        let mut rows = Vec::with_capacity(lines.len());
        let max = width.max(1) as usize;
        for line in lines {
            if line.width() <= max {
                rows.push(line);
                continue;
            }
            let text: Vec<_> = line.styled_graphemes(Style::default()).collect();
            let mut start = 0;
            while start < text.len() {
                let mut end = start;
                let mut cells = 0;
                let mut split = None;
                while let Some(g) = text.get(end) {
                    let w = Span::raw(g.symbol).width();
                    if cells + w > max && end > start {
                        // Prefer a word boundary. Very long paths and code
                        // still wrap, but never in the middle of a grapheme.
                        end = split.unwrap_or(end);
                        break;
                    }
                    cells += w;
                    end += 1;
                    if g.symbol == " " && end > start + 1 {
                        split = Some(end);
                    }
                }
                let mut spans: Vec<Span<'static>> = Vec::new();
                for g in &text[start..end] {
                    if let Some(s) = spans.last_mut().filter(|s| s.style == g.style) {
                        s.content.to_mut().push_str(g.symbol);
                    } else {
                        spans.push(Span::styled(g.symbol.to_owned(), g.style));
                    }
                }
                rows.push(Line::from(spans));
                start = end;
            }
        }
        Self { width, words: body.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count(), rows }
    }

    pub fn paint(&self, f: &mut ratatui::Frame, area: ratatui::layout::Rect, scroll: &mut usize) {
        use ratatui::layout::Rect;
        use ratatui::widgets::{Scrollbar, ScrollbarOrientation, ScrollbarState};
        let height = area.height as usize;
        if height == 0 || area.width == 0 {
            return;
        }
        let last = self.rows.len().saturating_sub(height);
        *scroll = (*scroll).min(last);
        for (i, line) in self.rows.iter().skip(*scroll).take(height).enumerate() {
            f.render_widget(line, Rect { y: area.y + i as u16, height: 1, ..area });
        }
        if last > 0 {
            let mut state = ScrollbarState::new(last + 1).position(*scroll);
            f.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .begin_symbol(None)
                    .end_symbol(None)
                    .thumb_style(theme::accent())
                    .track_style(theme::faint()),
                area,
                &mut state,
            );
        }
    }
}
