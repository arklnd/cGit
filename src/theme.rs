use ratatui::style::{Color, Modifier, Style};

pub const ACCENT: Color = Color::Cyan;
pub const MUTED: Color = Color::DarkGray;
pub const OK: Color = Color::Green;
pub const WARN: Color = Color::Yellow;
pub const ERR: Color = Color::Red;
pub const SEL_BG: Color = Color::Rgb(48, 54, 74);
pub const ADD_BG: Color = Color::Rgb(18, 52, 28);
pub const DEL_BG: Color = Color::Rgb(66, 24, 28);
/// The words that changed inside a line, on top of `ADD_BG` / `DEL_BG`.
pub const ADD_BG_STRONG: Color = Color::Rgb(32, 98, 52);
pub const DEL_BG_STRONG: Color = Color::Rgb(122, 38, 46);
/// The hatching that fills the side of a diff that has no line to show.
pub const HATCH: Color = Color::Rgb(62, 62, 70);
pub const OURS_BG: Color = Color::Rgb(18, 52, 28);
pub const THEIRS_BG: Color = Color::Rgb(20, 40, 72);

pub const GRAPH_COLORS: [Color; 8] = [
    Color::Cyan,
    Color::Magenta,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Red,
    Color::LightCyan,
    Color::LightMagenta,
];

pub fn selected() -> Style {
    Style::new().bg(SEL_BG).add_modifier(Modifier::BOLD)
}

pub fn muted() -> Style {
    Style::new().fg(MUTED)
}

pub fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

pub fn border(focused: bool) -> Style {
    Style::new().fg(if focused { ACCENT } else { MUTED })
}

/// Color for a one letter git status code.
pub fn status_color(code: char) -> Color {
    match code {
        'M' => Color::Yellow,
        'A' => Color::Green,
        'D' => Color::Red,
        'R' | 'C' => Color::Magenta,
        'T' => Color::Blue,
        '?' => Color::LightGreen,
        'U' => Color::Red,
        _ => Color::Gray,
    }
}
