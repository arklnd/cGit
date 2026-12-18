pub mod branches;
pub mod changes;
pub mod conflicts;
pub mod github;
pub mod history;
pub mod settings;
pub mod stashes;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::app::App;
use crate::hits::{Hit, Hits};
use crate::theme;
use crate::util::{copy_to_clipboard, width};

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

/// Put a whole commit hash on the clipboard and say so, with the hash in full so it is plain that
/// it is not the abbreviation shown on screen. `what` names it: "commit ", "parent 2 ".
pub fn copy_commit_hash(app: &mut App, what: &str, hash: &str) {
    copy_to_clipboard(hash);
    app.flash_ok(format!(
        "Copied {what}{hash} (needs a terminal with OSC 52 support)"
    ));
}

/// `y copy hash` on the right of the top border of a details pane, drawn over the block that
/// was already rendered into `area`. A click on it copies the commit hash, like the key does.
/// It is left out when the pane is too narrow to hold it beside its title (`title_w` wide).
pub fn copy_hash_chip(f: &mut Frame, hits: &mut Hits, area: Rect, title_w: usize) {
    const LABEL: &str = "y copy hash";
    let label_w = width(LABEL);
    let text_w = label_w + 2;
    let room = (area.width as usize).saturating_sub(2);
    if title_w + text_w + 4 > room {
        return;
    }
    let x0 = area.x + area.width - 1 - text_w as u16;
    hits.add(Rect::new(x0 + 1, area.y, label_w as u16, 1), Hit::CopyHash);
    let spans = vec![
        Span::raw(" "),
        Span::styled("y", Style::new().fg(theme::ACCENT)),
        Span::styled(LABEL[1..].to_string(), theme::muted()),
        Span::raw(" "),
    ];
    f.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect::new(x0, area.y, text_w as u16, 1),
    );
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
