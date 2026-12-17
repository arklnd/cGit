//! A scrollable text pane with word wrapping, for descriptions, comments, job lists and logs.

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, Paragraph};

use crate::hits::{Hit, Hits, Pane};
use crate::listview::draw_scrollbar;
use crate::theme;
use crate::util::width;

pub enum TLine {
    /// Styled spans that are cut off at the edge of the pane.
    Spans(Line<'static>),
    /// Plain text that is wrapped to the width of the pane.
    Text(String, Style),
    Blank,
}

impl TLine {
    pub fn text(s: impl Into<String>) -> TLine {
        TLine::Text(s.into(), Style::new())
    }

    pub fn muted(s: impl Into<String>) -> TLine {
        TLine::Text(s.into(), theme::muted())
    }
}

#[derive(Default)]
pub struct TextView {
    pub lines: Vec<TLine>,
    pub scroll: usize,
    /// Size of the viewport and the wrapped text as of the last draw (for scrolling).
    pub height: usize,
    pub total: usize,
    pub message: Option<String>,
    /// Show the end of the text at the next draw (its length is not known before that).
    end_pending: bool,
}

impl TextView {
    /// New content; the scroll position stays unless `top` is set.
    pub fn set(&mut self, lines: Vec<TLine>, top: bool) {
        self.lines = lines;
        self.message = None;
        self.end_pending = false;
        if top {
            self.scroll = 0;
        }
    }

    pub fn set_message(&mut self, msg: impl Into<String>) {
        self.lines.clear();
        self.message = Some(msg.into());
        self.scroll = 0;
        self.total = 0;
    }

    fn max_scroll(&self) -> usize {
        self.total.saturating_sub(self.height)
    }

    pub fn scroll_by(&mut self, delta: isize) {
        self.end_pending = false;
        self.scroll = (self.scroll as isize + delta).clamp(0, self.max_scroll() as isize) as usize;
    }

    pub fn page(&mut self, dir: isize) {
        self.scroll_by(dir * self.height.saturating_sub(1).max(1) as isize);
    }

    pub fn half_page(&mut self, dir: isize) {
        self.scroll_by(dir * (self.height / 2).max(1) as isize);
    }

    pub fn top(&mut self) {
        self.end_pending = false;
        self.scroll = 0;
    }

    pub fn bottom(&mut self) {
        self.end_pending = false;
        self.scroll = self.max_scroll();
    }

    /// Like `bottom`, for text that was just set and has not been laid out yet.
    pub fn jump_to_end(&mut self) {
        self.end_pending = true;
    }

    pub fn set_scroll_ratio(&mut self, ratio: f64) {
        self.end_pending = false;
        self.scroll = (ratio.clamp(0.0, 1.0) * self.max_scroll() as f64).round() as usize;
    }

    fn wrapped(&self, w: usize) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        for l in &self.lines {
            match l {
                TLine::Spans(line) => out.push(line.clone()),
                TLine::Blank => out.push(Line::raw("")),
                TLine::Text(text, style) => {
                    for piece in wrap(text, w) {
                        out.push(Line::styled(piece, *style));
                    }
                }
            }
        }
        out
    }
}

/// Break `text` into lines of at most `w` columns, at spaces where possible. The indentation of
/// a source line is kept on the lines it wraps into.
pub fn wrap(text: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut out = Vec::new();
    for raw in text.replace('\r', "").replace('\t', "    ").split('\n') {
        let lead = raw.chars().take_while(|c| *c == ' ').count().min(w / 2);
        let indent = " ".repeat(lead);
        let mut line = String::new();
        let mut used = 0;
        for word in raw.trim_start_matches(' ').split(' ') {
            if used == 0 {
                line.push_str(&indent);
                used = lead;
            } else if used + 1 + width(word) > w {
                out.push(std::mem::take(&mut line));
                line.push_str(&indent);
                used = lead;
            } else {
                line.push(' ');
                used += 1;
            }
            // a word longer than the pane is cut into pieces
            let mut rest = word;
            loop {
                let room = w.saturating_sub(used).max(1);
                if width(rest) <= room {
                    line.push_str(rest);
                    used += width(rest);
                    break;
                }
                let (mut cut, mut cols) = (0, 0);
                for (i, c) in rest.char_indices() {
                    let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
                    if cols + cw > room {
                        break;
                    }
                    cols += cw;
                    cut = i + c.len_utf8();
                }
                if cut == 0 {
                    cut = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                }
                line.push_str(&rest[..cut]);
                out.push(std::mem::take(&mut line));
                line.push_str(&indent);
                used = lead;
                rest = &rest[cut..];
                if rest.is_empty() {
                    break;
                }
            }
        }
        out.push(line);
    }
    out
}

pub fn render(
    f: &mut Frame,
    hits: &mut Hits,
    pane: Pane,
    area: Rect,
    view: &mut TextView,
    title: Line<'static>,
    focused: bool,
) {
    let block = Block::bordered()
        .title(title)
        .border_style(theme::border(focused));
    let inner = block.inner(area);
    f.render_widget(block, area);
    hits.add(area, Hit::Area(pane));
    view.height = inner.height as usize;
    if view.lines.is_empty() {
        view.total = 0;
        let msg = view.message.clone().unwrap_or_default();
        let y = inner.y + (inner.height / 2).min(inner.height.saturating_sub(1));
        f.render_widget(
            Paragraph::new(Line::styled(msg, theme::muted())).alignment(Alignment::Center),
            Rect::new(inner.x, y, inner.width, 1),
        );
        return;
    }
    let lines = view.wrapped(inner.width.saturating_sub(1) as usize);
    view.total = lines.len();
    if view.end_pending {
        view.end_pending = false;
        view.scroll = view.max_scroll();
    }
    view.scroll = view.scroll.min(view.max_scroll());
    let visible: Vec<Line<'static>> = lines
        .into_iter()
        .skip(view.scroll)
        .take(view.height)
        .collect();
    f.render_widget(
        Paragraph::new(visible),
        Rect::new(
            inner.x + 1,
            inner.y,
            inner.width.saturating_sub(1),
            inner.height,
        ),
    );
    draw_scrollbar(f, hits, pane, area, view.total, view.height, view.scroll);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_wrap_at_the_width() {
        assert_eq!(wrap("hello world foo", 11), ["hello world", "foo"]);
        assert_eq!(wrap("a b", 80), ["a b"]);
        assert_eq!(wrap("", 10), [""]);
        assert_eq!(wrap("one\ntwo", 10), ["one", "two"]);
    }

    #[test]
    fn long_words_are_cut_and_nothing_is_lost() {
        let out = wrap("abcdefghij", 4);
        assert_eq!(out, ["abcd", "efgh", "ij"]);
        let out = wrap("see https://example.com/a/very/long/link ok", 12);
        assert!(out.iter().all(|l| width(l) <= 12), "{out:?}");
        assert_eq!(
            out.concat().replace(' ', ""),
            "seehttps://example.com/a/very/long/linkok"
        );
    }

    #[test]
    fn indentation_survives_wrapping_and_wide_characters_fit() {
        let out = wrap("  indented text here", 10);
        assert_eq!(out[0], "  indented");
        assert!(out.iter().all(|l| width(l) <= 10), "{out:?}");
        let out = wrap("日本語日本語", 6);
        assert!(out.iter().all(|l| width(l) <= 6), "{out:?}");
        assert_eq!(out.concat(), "日本語日本語");
    }

    #[test]
    fn scrolling_is_clamped() {
        let mut v = TextView {
            total: 50,
            height: 10,
            ..Default::default()
        };
        v.scroll_by(100);
        assert_eq!(v.scroll, 40);
        v.scroll_by(-100);
        assert_eq!(v.scroll, 0);
        v.bottom();
        assert_eq!(v.scroll, 40);
        v.set_scroll_ratio(0.5);
        assert_eq!(v.scroll, 20);
    }
}
