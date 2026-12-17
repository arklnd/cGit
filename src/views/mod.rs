pub mod branches;
pub mod changes;
pub mod conflicts;
pub mod github;
pub mod history;
pub mod settings;
pub mod stashes;

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Block;

use crate::theme;

pub fn move_sel(sel: &mut usize, len: usize, delta: isize) {
    if len == 0 {
        *sel = 0;
        return;
    }
    *sel = (*sel as isize + delta).clamp(0, len as isize - 1) as usize;
}

pub fn pane_block(title: Line<'static>, focused: bool) -> Block<'static> {
    Block::bordered()
        .title(title)
        .border_style(theme::border(focused))
}

pub fn title(text: impl Into<String>, focused: bool) -> Line<'static> {
    let style = if focused {
        Style::new()
            .fg(theme::ACCENT)
            .add_modifier(ratatui::style::Modifier::BOLD)
    } else {
        Style::new().add_modifier(ratatui::style::Modifier::BOLD)
    };
    Line::from(Span::styled(format!(" {} ", text.into()), style))
}
