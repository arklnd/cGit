//! Clickable regions. Every frame the draw code registers what is where, so a mouse event can
//! be turned into "row 7 of the history list" without the views knowing about coordinates.

use ratatui::layout::Rect;

use crate::app::Tab;
use crate::panes::{Divider, Geom};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    ChangesList,
    ChangesDiff,
    HistoryGraph,
    HistoryFiles,
    HistoryDiff,
    Branches,
    StashList,
    StashDiff,
    ConflictList,
    ConflictDoc,
    Settings,
    /// The list of pull requests, issues or workflow runs.
    GhList,
    /// The text beside it: a description, comments, jobs, a log.
    GhText,
    /// The diff of a pull request.
    GhDiff,
    Switcher,
    Menu,
    Help,
    Message,
    /// Input, confirmation and commit popups: they never close on an outside click.
    Dialog,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Tab(Tab),
    /// A section of the GitHub tab (pull requests, issues, runs).
    Section(usize),
    /// A selectable row; the number is the pane's own item index.
    Row(Pane, usize),
    /// Anywhere inside a pane.
    Area(Pane),
    /// The scrollbar track of a pane.
    Bar(Pane),
    /// The sideways scrollbar track of a diff, on its bottom border.
    HBar(Pane),
    /// The diff layout chip (unified / side-by-side) in a diff header.
    Layout,
    /// The unchanged-lines chip (folded / full file) in a diff header.
    Unchanged,
    /// The commit hash of a details area and the chip beside it: a click copies the full hash.
    CopyHash,
    /// One parent hash (by position) on the "Parents" line of the commit details: a click
    /// copies that parent's full hash.
    CopyParent(usize),
    /// The dimmed area around a popup.
    Backdrop,
}

impl Hit {
    pub fn pane(self) -> Option<Pane> {
        match self {
            Hit::Row(p, _) | Hit::Area(p) | Hit::Bar(p) | Hit::HBar(p) => Some(p),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Hits {
    items: Vec<(Rect, Hit)>,
    /// Borders between panes that can be dragged. They are kept apart from `items` so a
    /// scrollbar that shares the seam keeps its clicks.
    dividers: Vec<(Rect, Divider, Geom)>,
    /// Entries from this index on belong to an open popup and block everything below.
    modal_from: Option<usize>,
}

fn inside(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

impl Hits {
    pub fn clear(&mut self) {
        self.items.clear();
        self.dividers.clear();
        self.modal_from = None;
    }

    pub fn add(&mut self, rect: Rect, hit: Hit) {
        if rect.width > 0 && rect.height > 0 {
            self.items.push((rect, hit));
        }
    }

    pub fn add_divider(&mut self, d: Divider, rect: Rect, geom: Geom) {
        if rect.width > 0 && rect.height > 0 {
            self.dividers.push((rect, d, geom));
        }
    }

    /// The divider under the pointer (none while a popup is open).
    pub fn divider_at(&self, x: u16, y: u16) -> Option<(Divider, Geom)> {
        if self.modal_from.is_some() {
            return None;
        }
        self.dividers
            .iter()
            .find(|(r, _, _)| inside(*r, x, y))
            .map(|(_, d, g)| (*d, *g))
    }

    pub fn divider(&self, d: Divider) -> Option<Geom> {
        self.dividers
            .iter()
            .find(|(_, id, _)| *id == d)
            .map(|(_, _, g)| *g)
    }

    pub fn divider_rect(&self, d: Divider) -> Option<Rect> {
        self.dividers
            .iter()
            .find(|(_, id, _)| *id == d)
            .map(|(r, _, _)| *r)
    }

    /// Everything registered from now on is part of a popup; the screen below stops reacting.
    pub fn begin_modal(&mut self) {
        self.modal_from = Some(self.items.len());
    }

    /// The topmost region under the pointer.
    pub fn at(&self, x: u16, y: u16) -> Option<(Rect, Hit)> {
        let from = self.modal_from.unwrap_or(0);
        self.items[from..]
            .iter()
            .rev()
            .find(|(r, _)| inside(*r, x, y))
            .copied()
    }

    #[cfg(test)]
    pub fn find(&self, wanted: Hit) -> Option<Rect> {
        self.items
            .iter()
            .find(|(_, h)| *h == wanted)
            .map(|(r, _)| *r)
    }
}

/// Where a click at screen row `y` lands on a scrollbar track, as 0.0 (top) to 1.0 (bottom).
pub fn track_ratio(track: Rect, y: u16) -> f64 {
    if track.height <= 1 {
        return 0.0;
    }
    let rel = y.saturating_sub(track.y).min(track.height - 1) as f64;
    rel / (track.height - 1) as f64
}

/// Where a click at screen column `x` lands on a sideways scrollbar track, as 0.0 (left) to
/// 1.0 (right).
pub fn track_ratio_x(track: Rect, x: u16) -> f64 {
    if track.width <= 1 {
        return 0.0;
    }
    let rel = x.saturating_sub(track.x).min(track.width - 1) as f64;
    rel / (track.width - 1) as f64
}
