//! The interface's colours and marks: Paragma's violet for what matters
//! (headings, the chosen row, icons, titles), as the colour of letters;
//! the tab of the section shown is the only box of colour. Quiet
//! greys for the rest, green for done and red for trouble, on the
//! terminal's own background. No mark is one a terminal draws as a
//! coloured emoji (☑, ⚙, ⚠, ▶ are), and every mark is in JetBrains Mono,
//! Cascadia and Consolas (▰, ⇅, ↳, ✦, ▣ are not in all of them).

use ratatui::style::{Color, Modifier, Style};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

/// The colours of one background: the terminal's own, dark or light.
struct Palette {
    accent: Color,
    accent_deep: Color,
    frame: Color,
    text: Color,
    dim: Color,
    faint: Color,
    ok: Color,
    bad: Color,
    warn: Color,
    code: Color,
    link: Color,
    hover_bg: Color,
    bright: Color,
    /// One colour a section: its dot, its name when chosen, its headings.
    sections: [Color; 10],
}

const DARK: Palette = Palette {
    accent: Color::Rgb(167, 139, 250),
    accent_deep: Color::Rgb(124, 58, 237),
    frame: Color::Rgb(84, 66, 140),
    text: Color::Rgb(226, 226, 232),
    dim: Color::Rgb(160, 156, 178),
    faint: Color::Rgb(98, 92, 122),
    ok: Color::Rgb(110, 207, 150),
    bad: Color::Rgb(248, 113, 113),
    warn: Color::Rgb(251, 191, 36),
    code: Color::Rgb(147, 197, 253),
    link: Color::Rgb(125, 211, 252),
    hover_bg: Color::Rgb(36, 36, 42),
    bright: Color::Rgb(255, 255, 255),
    sections: [
        Color::Rgb(167, 139, 250), // Home: violet
        Color::Rgb(96, 165, 250),  // Projects: blue
        Color::Rgb(34, 211, 238),  // Notes: cyan
        Color::Rgb(74, 222, 128),  // Plan: green
        Color::Rgb(250, 204, 21),  // Files: yellow
        Color::Rgb(251, 146, 60),  // Agents: orange
        Color::Rgb(244, 114, 182), // Activity: pink
        Color::Rgb(56, 189, 248),  // Sync: sky
        Color::Rgb(161, 161, 170), // Setup: grey
        Color::Rgb(196, 181, 253), // User: lavender
    ],
};

/// For a light background: the same colours, deep enough to read on white.
const LIGHT: Palette = Palette {
    accent: Color::Rgb(109, 40, 217),
    accent_deep: Color::Rgb(124, 58, 237),
    frame: Color::Rgb(186, 170, 232),
    text: Color::Rgb(28, 28, 36),
    dim: Color::Rgb(82, 78, 102),
    faint: Color::Rgb(140, 134, 160),
    ok: Color::Rgb(21, 128, 61),
    bad: Color::Rgb(185, 28, 28),
    warn: Color::Rgb(161, 98, 7),
    code: Color::Rgb(29, 78, 216),
    link: Color::Rgb(3, 105, 161),
    hover_bg: Color::Rgb(234, 234, 240),
    bright: Color::Rgb(0, 0, 0),
    sections: [
        Color::Rgb(109, 40, 217),
        Color::Rgb(29, 78, 216),
        Color::Rgb(14, 116, 144),
        Color::Rgb(21, 128, 61),
        Color::Rgb(161, 98, 7),
        Color::Rgb(194, 65, 12),
        Color::Rgb(190, 24, 93),
        Color::Rgb(3, 105, 161),
        Color::Rgb(82, 82, 91),
        Color::Rgb(109, 40, 217),
    ],
};

static ON_LIGHT: AtomicBool = AtomicBool::new(false);
static NERD: AtomicBool = AtomicBool::new(false);

/// The sections' icons from a Nerd Font (Font Awesome and Octicons, in
/// every Nerd Font): house, folders, note, checklist, paperclip, robot,
/// history, cloud, gear.
const NERD_ICONS: [&str; 10] = [
    "\u{f015}", "\u{f07c}", "\u{f15c}", "\u{f0ae}", "\u{f0c6}", "\u{f477}", "\u{f1da}", "\u{f0c2}", "\u{f013}",
    "\u{f007}",
];
/// The same in shapes every font has.
const PLAIN_ICONS: [&str; 10] = ["⌂", "◇", "■", "✓", "□", "●", "≡", "↕", "*", "○"];

/// A section's icon, by its index in SECTIONS.
pub fn icon(i: usize) -> &'static str {
    if NERD.load(Ordering::Relaxed) { NERD_ICONS[i.min(9)] } else { PLAIN_ICONS[i.min(9)] }
}

/// Nerd Font icons, or the plain ones: config.toml's icons (nerd, plain),
/// else nerd only where the terminal is known to show them. A Nerd Font
/// installed but not the terminal's own shows as question marks.
pub fn set_icons(setting: &str) {
    let nerd = match setting {
        "nerd" => true,
        "plain" => false,
        _ => terminal_has_nerd_font(),
    };
    NERD.store(nerd, Ordering::Relaxed);
}

/// Whether this terminal shows a Nerd Font's icons: WezTerm, Ghostty and
/// kitty draw them whatever the font; Windows Terminal when its settings
/// name a Nerd Font.
fn terminal_has_nerd_font() -> bool {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    if ["WezTerm", "ghostty"].contains(&var("TERM_PROGRAM").as_str()) || var("TERM") == "xterm-kitty" {
        return true;
    }
    if var("WT_SESSION").is_empty() {
        return false;
    }
    let local = std::path::PathBuf::from(var("LOCALAPPDATA"));
    [
        "Packages/Microsoft.WindowsTerminal_8wekyb3d8bbwe/LocalState/settings.json",
        "Packages/Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe/LocalState/settings.json",
        "Microsoft/Windows Terminal/settings.json",
    ]
    .iter()
    .any(|f| std::fs::read_to_string(local.join(f)).is_ok_and(|text| names_nerd_font(&text)))
}

/// Whether Windows Terminal's settings name a Nerd Font as a font: its
/// name says Nerd Font, or ends in NF, NFM or NFP.
pub(super) fn names_nerd_font(settings: &str) -> bool {
    settings.lines().any(|l| {
        let Some((key, value)) = l.trim().split_once(':') else { return false };
        if !["\"face\"", "\"fontFace\""].contains(&key.trim()) {
            return false;
        }
        value
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| ["nerd", "nf", "nfm", "nfp"].contains(&w.to_lowercase().as_str()))
    })
}

thread_local! {
    /// The section shown: its colour for the headings drawn now.
    static SECTION: Cell<usize> = const { Cell::new(0) };
}

fn p() -> &'static Palette {
    if ON_LIGHT.load(Ordering::Relaxed) { &LIGHT } else { &DARK }
}

/// The colours for a light background, or a dark one.
pub fn set_light(on: bool) {
    ON_LIGHT.store(on, Ordering::Relaxed);
}

/// Whether the terminal's background is light: config.toml's theme
/// (dark, light), else what the terminal says of itself (COLORFGBG, set by
/// some terminals: its last number 7 or 15 is a light background). A
/// terminal that says nothing is taken as dark.
pub fn light_background(setting: &str) -> bool {
    match setting {
        "light" => true,
        "dark" => false,
        _ => std::env::var("COLORFGBG")
            .ok()
            .and_then(|v| v.rsplit(';').next().and_then(|b| b.trim().parse::<u8>().ok()))
            .is_some_and(|bg| bg == 7 || bg == 15),
    }
}

/// The section drawn now (its index in SECTIONS): headings take its colour.
pub fn set_section(i: usize) {
    SECTION.with(|s| s.set(i.min(9)));
}

/// A section's own colour, by its index in SECTIONS.
pub fn section(i: usize) -> Color {
    p().sections[i.min(9)]
}

/// The banner's letters and their shadow (as in the README's banner).
pub fn banner() -> (Color, Color) {
    (Color::Rgb(139, 92, 246), Color::Rgb(76, 53, 140))
}

pub fn frame() -> Color {
    p().frame
}
/// Behind the editor's line the cursor is on: a quiet grey.
pub fn hover_bg() -> Color {
    p().hover_bg
}

/// The marks of the sections and of what is in them.
pub mod mark {
    pub const HOME: &str = "⌂";
    pub const PROJECTS: &str = "◆";
    pub const NOTES: &str = "■";
    pub const PLAN: &str = "▲";
    pub const FILES: &str = "□";
    pub const AGENTS: &str = "●";
    pub const ACTIVITY: &str = "≡";
    pub const SYNC: &str = "↕";
    pub const SETUP: &str = "◇";
    pub const FOLDER_OPEN: &str = "▾";
    pub const FOLDER: &str = "▸";
    pub const NOTE: &str = "·";
    pub const TODO: &str = "○";
    pub const DONE: &str = "●";
    pub const LATER: &str = "◌";
    pub const QUESTION: &str = "?";
    pub const HANDOFF: &str = "→";
    pub const CURRENT: &str = "●";
    /// Before the chosen row.
    pub const BAR: &str = "›";
    pub const WARN: &str = "!";
    /// Changed here, not sent yet.
    pub const UNSENT: &str = "↑";
    pub const ON: &str = "●";
    pub const OFF: &str = "○";
}

pub fn text() -> Style {
    Style::default().fg(p().text)
}
pub fn dim() -> Style {
    Style::default().fg(p().dim)
}
pub fn faint() -> Style {
    Style::default().fg(p().faint)
}
pub fn accent() -> Style {
    Style::default().fg(p().accent)
}
/// A heading: bold, in the colour of the section shown.
pub fn heading() -> Style {
    Style::default().fg(section(SECTION.with(|s| s.get()))).add_modifier(Modifier::BOLD)
}
pub fn ok() -> Style {
    Style::default().fg(p().ok)
}
pub fn bad() -> Style {
    Style::default().fg(p().bad)
}
pub fn warn() -> Style {
    Style::default().fg(p().warn)
}
pub fn code() -> Style {
    Style::default().fg(p().code)
}
pub fn link() -> Style {
    Style::default().fg(p().link).add_modifier(Modifier::UNDERLINED)
}
/// The chosen row of the list that has the keys: its letters violet and
/// bold, with › before it; no box of colour.
pub fn chosen() -> Style {
    Style::default().fg(p().accent).add_modifier(Modifier::BOLD)
}
/// The row the mouse is over: its letters lit, white and bold; no box.
pub fn hovered() -> Style {
    Style::default().fg(p().bright).add_modifier(Modifier::BOLD)
}
/// The chosen row of a list that does not have the keys now.
pub fn chosen_idle() -> Style {
    Style::default().fg(p().accent)
}
/// Selected text in the editor.
pub fn selected() -> Style {
    Style::default().fg(Color::White).bg(p().accent_deep)
}
pub fn border(focused: bool) -> Style {
    if focused { Style::default().fg(p().accent) } else { Style::default().fg(p().frame) }
}
/// A key in the hints at the top and the bottom: a violet pill (the only
/// boxes of colour).
pub fn key() -> Style {
    Style::default().fg(Color::White).bg(p().accent_deep).add_modifier(Modifier::BOLD)
}
/// A button, a tab, a title: words, the main one violet.
pub fn button() -> Style {
    Style::default().fg(p().dim)
}
pub fn button_main() -> Style {
    Style::default().fg(p().accent).add_modifier(Modifier::BOLD)
}
/// A section's icon: violet, bold when it is the chosen section.
pub fn tile(lit: bool) -> Style {
    if lit { Style::default().fg(p().accent).add_modifier(Modifier::BOLD) } else { Style::default().fg(p().accent) }
}
