use ratatui::Frame;
use ratatui::layout::{Alignment, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState};

use crate::git::diff::{Diff, LineKind};
use crate::theme;
use crate::util::slice_width;

#[derive(Default)]
pub struct DiffView {
    pub diff: Diff,
    pub scroll: usize,
    pub hscroll: usize,
    /// Selected hunk (for navigation and hunk staging).
    pub hunk: usize,
    /// Viewport height of the last render.
    pub height: usize,
    pub message: Option<String>,
}

impl DiffView {
    pub fn set_text(&mut self, text: &str, keep_position: bool) {
        self.diff = Diff::parse(text);
        self.message = None;
        if keep_position {
            self.hunk = self.hunk.min(self.diff.hunks.len().saturating_sub(1));
            self.scroll = self.scroll.min(self.max_scroll());
        } else {
            self.scroll = 0;
            self.hscroll = 0;
            self.hunk = 0;
        }
    }

    pub fn set_message(&mut self, msg: impl Into<String>) {
        self.diff = Diff::default();
        self.message = Some(msg.into());
        self.scroll = 0;
        self.hscroll = 0;
        self.hunk = 0;
    }

    fn max_scroll(&self) -> usize {
        self.diff.lines.len().saturating_sub(self.height.max(1))
    }

    pub fn scroll_by(&mut self, delta: isize) {
        let next = (self.scroll as isize + delta).max(0) as usize;
        self.scroll = next.min(self.max_scroll());
        self.sync_hunk_to_scroll();
    }

    pub fn page(&mut self, dir: isize) {
        let step = (self.height.max(2) as isize - 2).max(1);
        self.scroll_by(dir * step);
    }

    pub fn half_page(&mut self, dir: isize) {
        let step = (self.height.max(2) as isize / 2).max(1);
        self.scroll_by(dir * step);
    }

    pub fn top(&mut self) {
        self.scroll = 0;
        self.hunk = 0;
    }

    pub fn bottom(&mut self) {
        self.scroll = self.max_scroll();
        self.sync_hunk_to_scroll();
    }

    pub fn hscroll_by(&mut self, delta: isize) {
        self.hscroll = (self.hscroll as isize + delta).max(0) as usize;
    }

    fn sync_hunk_to_scroll(&mut self) {
        let bottom = self.scroll + self.height;
        if let Some(i) = self.diff.hunks.iter().rposition(|h| h.start <= self.scroll) {
            self.hunk = i;
        } else if !self.diff.hunks.is_empty() {
            self.hunk = 0;
        }
        // if the selected hunk is entirely below the viewport pick the first visible one
        if let Some(h) = self.diff.hunks.get(self.hunk)
            && h.start >= bottom
        {
            self.hunk = self
                .diff
                .hunks
                .iter()
                .position(|h| h.start >= self.scroll)
                .unwrap_or(self.hunk);
        }
    }

    pub fn next_hunk(&mut self) {
        if self.diff.hunks.is_empty() {
            return;
        }
        if self.hunk + 1 < self.diff.hunks.len() {
            self.hunk += 1;
        }
        self.reveal_hunk();
    }

    pub fn prev_hunk(&mut self) {
        if self.hunk > 0 {
            self.hunk -= 1;
        }
        self.reveal_hunk();
    }

    fn reveal_hunk(&mut self) {
        if let Some(h) = self.diff.hunks.get(self.hunk) {
            self.scroll = h.start.saturating_sub(1).min(self.max_scroll());
        }
    }

    pub fn selected_patch(&self) -> Option<String> {
        self.diff.hunk_patch(self.hunk)
    }
}

pub fn render(f: &mut Frame, area: Rect, view: &mut DiffView, title: Line<'static>, focused: bool) {
    let block = Block::bordered()
        .title(title)
        .border_style(theme::border(focused));
    let inner = block.inner(area);
    f.render_widget(block, area);
    view.height = inner.height as usize;

    if view.diff.is_empty() {
        let msg = view
            .message
            .clone()
            .unwrap_or_else(|| "Nothing to show".to_string());
        let y = inner.height / 2;
        let r = Rect::new(
            inner.x,
            inner.y + y.min(inner.height.saturating_sub(1)),
            inner.width,
            1,
        );
        f.render_widget(
            Paragraph::new(Line::styled(msg, theme::muted())).alignment(Alignment::Center),
            r,
        );
        return;
    }

    view.scroll = view.scroll.min(view.max_scroll());
    let total = view.diff.lines.len();
    let sel = view.diff.hunks.get(view.hunk).map(|h| (h.start, h.end));

    let mut lines: Vec<Line> = Vec::with_capacity(view.height);
    for idx in view.scroll..(view.scroll + view.height).min(total) {
        let l = &view.diff.lines[idx];
        let in_sel = focused && sel.is_some_and(|(s, e)| idx >= s && idx < e);
        let bar = if in_sel {
            Span::styled("▎", Style::new().fg(theme::ACCENT))
        } else {
            Span::raw(" ")
        };

        let (fg, bg, bold) = match l.kind {
            LineKind::Meta => (theme::MUTED, None, l.raw.starts_with("diff ")),
            LineKind::Hunk => (Color::Cyan, None, in_sel),
            LineKind::Add => (Color::Green, Some(theme::ADD_BG), false),
            LineKind::Del => (Color::Red, Some(theme::DEL_BG), false),
            LineKind::Context => (Color::Reset, None, false),
            LineKind::NoNewline => (theme::MUTED, None, false),
        };
        let mut style = Style::new().fg(fg);
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }

        let num = |n: Option<u32>| match n {
            Some(n) => format!("{n:>4}"),
            None => "    ".to_string(),
        };
        let gutter = if matches!(l.kind, LineKind::Add | LineKind::Del | LineKind::Context) {
            format!("{} {} ", num(l.old_no), num(l.new_no))
        } else {
            String::new()
        };
        let text_w = (inner.width as usize).saturating_sub(1 + gutter.len());

        let display = l.raw.trim_end_matches('\r').replace('\t', "    ");
        let text = slice_width(&display, view.hscroll, text_w);
        let mut line = Line::from(vec![
            bar,
            Span::styled(gutter, theme::muted()),
            Span::styled(text, style),
        ]);
        if let Some(bg) = bg {
            line = line.style(Style::new().bg(bg));
        }
        lines.push(line);
    }
    f.render_widget(Paragraph::new(lines), inner);

    if total > view.height {
        let mut sb = ScrollbarState::new(total.saturating_sub(view.height)).position(view.scroll);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None),
            area.inner(Margin {
                vertical: 1,
                horizontal: 0,
            }),
            &mut sb,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> DiffView {
        let mut text = String::from("diff --git a/f b/f\n--- a/f\n+++ b/f\n");
        for h in 0..3 {
            text.push_str(&format!("@@ -{0},2 +{0},2 @@\n a\n-b\n+c\n", h * 10 + 1));
        }
        let mut v = DiffView {
            height: 4,
            ..Default::default()
        };
        v.set_text(&text, false);
        v
    }

    #[test]
    fn hunk_navigation() {
        let mut v = sample();
        assert_eq!(v.hunk, 0);
        v.next_hunk();
        assert_eq!(v.hunk, 1);
        v.next_hunk();
        v.next_hunk();
        assert_eq!(v.hunk, 2);
        v.prev_hunk();
        assert_eq!(v.hunk, 1);
        assert!(v.selected_patch().unwrap().contains("@@ -11,2 +11,2 @@"));
    }

    #[test]
    fn scrolling_is_clamped() {
        let mut v = sample();
        v.scroll_by(-5);
        assert_eq!(v.scroll, 0);
        v.scroll_by(1000);
        assert_eq!(v.scroll, v.diff.lines.len() - 4);
        v.top();
        assert_eq!(v.scroll, 0);
    }
}
