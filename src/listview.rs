//! Scroll state plus a list renderer that only builds the rows that are on screen.
//!
//! Building a `ListItem` per row on every frame is what made long histories sluggish; with
//! this, drawing costs the same for 30 rows or 30,000, and every list gets a scrollbar that
//! can be clicked and dragged.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{List, ListItem, Scrollbar, ScrollbarOrientation, ScrollbarState};

use crate::hits::{Hit, Hits, Pane};
use crate::theme;

/// Viewport of a list. `offset` is the first visible row.
#[derive(Default, Clone, Copy, Debug)]
pub struct Scroll {
    pub offset: usize,
    /// Number of rows and rows that fit, as of the last draw (needed by the mouse handlers).
    pub total: usize,
    pub cap: usize,
    /// The selection the viewport last scrolled to; it only follows the selection when that
    /// changes, so the wheel and scrollbar can move the viewport away from it.
    followed: Option<usize>,
}

impl Scroll {
    pub fn max_offset(&self) -> usize {
        self.total.saturating_sub(self.cap)
    }

    pub fn by(&mut self, delta: isize) {
        self.offset = (self.offset as isize + delta).clamp(0, self.max_offset() as isize) as usize;
    }

    pub fn set_ratio(&mut self, ratio: f64) {
        self.offset = (ratio.clamp(0.0, 1.0) * self.max_offset() as f64).round() as usize;
    }

    /// Scroll so that `row` is visible and remember it as the followed selection.
    pub fn reveal(&mut self, row: usize) {
        if row < self.offset {
            self.offset = row;
        } else if self.cap > 0 && row >= self.offset + self.cap {
            self.offset = row + 1 - self.cap;
        }
    }
}

pub struct RowList {
    pub pane: Pane,
    /// The bordered block; the scrollbar is drawn over its right edge.
    pub outer: Rect,
    pub inner: Rect,
    /// Number of display rows.
    pub total: usize,
    /// Terminal rows per item (1 for plain lists, 2 for two-line items).
    pub row_h: u16,
    /// Display row of the selection.
    pub selected: Option<usize>,
    pub highlight: Style,
}

/// Draw the visible part of a list. `build(row)` creates the item for a display row and says
/// which of the pane's items (if any) a click on it selects.
pub fn render_rows<F>(
    f: &mut Frame,
    hits: &mut Hits,
    spec: &RowList,
    scroll: &mut Scroll,
    mut build: F,
) where
    F: FnMut(usize) -> (ListItem<'static>, Option<usize>),
{
    let row_h = spec.row_h.max(1);
    let cap = (spec.inner.height / row_h) as usize;
    scroll.total = spec.total;
    scroll.cap = cap;
    if scroll.followed != spec.selected {
        if let Some(s) = spec.selected {
            scroll.reveal(s);
        }
        scroll.followed = spec.selected;
    }
    scroll.offset = scroll.offset.min(scroll.max_offset());

    hits.add(spec.outer, Hit::Area(spec.pane));
    let end = (scroll.offset + cap).min(spec.total);
    let mut items = Vec::with_capacity(end.saturating_sub(scroll.offset));
    for (n, row) in (scroll.offset..end).enumerate() {
        let (mut item, logical) = build(row);
        if Some(row) == spec.selected {
            item = item.style(spec.highlight);
        }
        if let Some(index) = logical {
            let y = spec.inner.y + n as u16 * row_h;
            hits.add(
                Rect::new(spec.inner.x, y, spec.inner.width, row_h),
                Hit::Row(spec.pane, index),
            );
        }
        items.push(item);
    }
    f.render_widget(List::new(items), spec.inner);
    draw_scrollbar(
        f,
        hits,
        spec.pane,
        spec.outer,
        spec.total,
        cap,
        scroll.offset,
    );
}

/// A scrollbar on the right border of `outer`; does nothing when everything fits.
pub fn draw_scrollbar(
    f: &mut Frame,
    hits: &mut Hits,
    pane: Pane,
    outer: Rect,
    total: usize,
    viewport: usize,
    offset: usize,
) {
    if viewport == 0 || total <= viewport || outer.height < 3 || outer.width < 2 {
        return;
    }
    let track = Rect::new(outer.x + outer.width - 1, outer.y + 1, 1, outer.height - 2);
    // `content_length` is the number of scroll positions plus one, so the thumb reaches both ends
    let mut state = ScrollbarState::new(total - viewport + 1)
        .position(offset)
        .viewport_content_length(viewport);
    f.render_stateful_widget(
        Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .thumb_symbol("█")
            .style(Style::new().fg(theme::MUTED)),
        track,
        &mut state,
    );
    hits.add(track, Hit::Bar(pane));
}

/// A scrollbar along the bottom border of `outer`, for text wider than its viewport. `total` and
/// `viewport` are in columns; it does nothing when everything fits.
pub fn draw_hscrollbar(
    f: &mut Frame,
    hits: &mut Hits,
    pane: Pane,
    outer: Rect,
    total: usize,
    viewport: usize,
    offset: usize,
) {
    if viewport == 0 || total <= viewport || outer.width < 3 || outer.height < 2 {
        return;
    }
    let track = Rect::new(outer.x + 1, outer.y + outer.height - 1, outer.width - 2, 1);
    let mut state = ScrollbarState::new(total - viewport + 1)
        .position(offset)
        .viewport_content_length(viewport);
    f.render_stateful_widget(
        Scrollbar::new(ScrollbarOrientation::HorizontalBottom)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("─"))
            .thumb_symbol("█")
            .style(Style::new().fg(theme::MUTED)),
        track,
        &mut state,
    );
    hits.add(track, Hit::HBar(pane));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_follows_the_selection_only_when_it_moves() {
        let mut s = Scroll {
            total: 100,
            cap: 10,
            ..Default::default()
        };
        s.reveal(25);
        assert_eq!(s.offset, 16);
        s.reveal(3);
        assert_eq!(s.offset, 3);
        s.by(1000);
        assert_eq!(s.offset, 90, "clamped to the last full page");
        s.by(-1000);
        assert_eq!(s.offset, 0);
        s.set_ratio(0.5);
        assert_eq!(s.offset, 45);
        s.set_ratio(7.0);
        assert_eq!(s.offset, 90);
    }

    #[test]
    fn scrollbar_ratio_maps_the_track() {
        let track = Rect::new(9, 2, 1, 11);
        assert_eq!(crate::hits::track_ratio(track, 2), 0.0);
        assert_eq!(crate::hits::track_ratio(track, 7), 0.5);
        assert_eq!(crate::hits::track_ratio(track, 12), 1.0);
        assert_eq!(crate::hits::track_ratio(track, 99), 1.0);
    }
}
