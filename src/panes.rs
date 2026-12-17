//! Pane sizes the user can change: drag the border between two panes with the mouse, or use the
//! keys (`<` `>` and `[` `]`). Sizes are kept as a share of the available width or height, so
//! they survive a terminal resize, and are saved with the other settings.
//!
//! Every frame a view that has a divider registers it (where it is, how big the first pane is and
//! how far it may go, see [`Geom`]); the mouse and key handlers work from that, so they never
//! need to know how a tab lays itself out.

use std::time::Instant;

use ratatui::layout::Rect;

use crate::app::{App, Tab};
use crate::hits::Hits;
use crate::mouse::DOUBLE_CLICK;

/// The narrowest a left pane may become, and the least room the pane next to it keeps.
pub const MIN_FIRST: u16 = 14;
pub const MIN_SECOND: u16 = 20;
/// The history file list never shrinks below a border pair plus one row.
pub const MIN_ROWS: u16 = 3;
/// The diff below the history file list keeps at least this many rows.
pub const MIN_DIFF_ROWS: u16 = 4;

/// How far one key press moves a divider, in thousandths of the available space.
const KEY_STEP: u32 = 30;
/// Stored sizes stay within this range (thousandths).
const LIMITS: (u16, u16) = (50, 950);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    /// Panes side by side: the divider is a vertical line and moves left and right.
    Columns,
    /// Panes stacked: the divider is a horizontal line and moves up and down.
    Rows,
}

/// A border between two panes that can be moved.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Divider {
    Changes,
    History,
    Branches,
    Stashes,
    Conflicts,
    Settings,
    /// Between the changed-files list and the diff of a commit.
    HistoryFiles,
    Github,
}

impl Divider {
    pub const ALL: [Divider; 8] = [
        Divider::Changes,
        Divider::History,
        Divider::Branches,
        Divider::Stashes,
        Divider::Conflicts,
        Divider::Settings,
        Divider::HistoryFiles,
        Divider::Github,
    ];

    fn index(self) -> usize {
        Divider::ALL.iter().position(|d| *d == self).unwrap_or(0)
    }

    /// The name in the settings file.
    fn key(self) -> &'static str {
        match self {
            Divider::Changes => "split_changes",
            Divider::History => "split_history",
            Divider::Branches => "split_branches",
            Divider::Stashes => "split_stashes",
            Divider::Conflicts => "split_conflicts",
            Divider::Settings => "split_settings",
            Divider::HistoryFiles => "split_history_files",
            Divider::Github => "split_github",
        }
    }

    pub fn axis(self) -> Axis {
        match self {
            Divider::HistoryFiles => Axis::Rows,
            _ => Axis::Columns,
        }
    }

    /// The divider of `tab` along `axis`, if it has one.
    pub fn of(tab: Tab, axis: Axis) -> Option<Divider> {
        match (tab, axis) {
            (Tab::Changes, Axis::Columns) => Some(Divider::Changes),
            (Tab::History, Axis::Columns) => Some(Divider::History),
            (Tab::History, Axis::Rows) => Some(Divider::HistoryFiles),
            (Tab::Branches, Axis::Columns) => Some(Divider::Branches),
            (Tab::Stashes, Axis::Columns) => Some(Divider::Stashes),
            (Tab::Conflicts, Axis::Columns) => Some(Divider::Conflicts),
            (Tab::Settings, Axis::Columns) => Some(Divider::Settings),
            (Tab::Github, Axis::Columns) => Some(Divider::Github),
            _ => None,
        }
    }

    fn on_tab(self, tab: Tab) -> bool {
        Divider::of(tab, self.axis()) == Some(self)
    }
}

/// The sizes the user chose, in thousandths of the available width (or height); `None` keeps
/// the built-in size.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Splits([Option<u16>; 8]);

impl Splits {
    pub fn get(&self, d: Divider) -> Option<u16> {
        self.0[d.index()]
    }

    pub fn set(&mut self, d: Divider, permille: u16) {
        self.0[d.index()] = Some(permille.clamp(LIMITS.0, LIMITS.1));
    }

    pub fn reset(&mut self, d: Divider) {
        self.0[d.index()] = None;
    }

    pub fn reset_all(&mut self) {
        self.0 = Default::default();
    }

    pub fn reset_tab(&mut self, tab: Tab) {
        for d in Divider::ALL {
            if d.on_tab(tab) {
                self.reset(d);
            }
        }
    }

    pub fn is_default(&self) -> bool {
        self.0.iter().all(|v| v.is_none())
    }

    pub fn tab_is_default(&self, tab: Tab) -> bool {
        Divider::ALL
            .iter()
            .all(|d| !d.on_tab(tab) || self.get(*d).is_none())
    }

    /// Take one `key = value` line of the settings file; false when it is not a split.
    pub fn parse(&mut self, key: &str, value: &str) -> bool {
        let Some(d) = Divider::ALL.iter().find(|d| d.key() == key) else {
            return false;
        };
        let percent = value.trim_end_matches('%').trim().parse::<f32>().ok();
        if let Some(p) = percent.filter(|p| p.is_finite()) {
            let permille = (p * 10.0).round();
            if permille >= LIMITS.0 as f32 && permille <= LIMITS.1 as f32 {
                self.0[d.index()] = Some(permille as u16);
            }
        }
        true
    }

    /// The lines for the settings file (only the sizes that were changed).
    pub fn serialize(&self) -> String {
        Divider::ALL
            .iter()
            .filter_map(|d| {
                let v = self.get(*d)?;
                Some(format!("{} = {}.{}\n", d.key(), v / 10, v % 10))
            })
            .collect()
    }
}

/// Where a divider is and how far it can move, as registered by the last frame. `size` is the
/// extent of the first pane (its width or height); the second pane starts at `origin + size`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Geom {
    pub origin: u16,
    pub total: u16,
    pub size: u16,
    pub min: u16,
    pub max: u16,
}

impl Geom {
    pub fn clamp(&self, size: i32) -> u16 {
        let hi = self.max.min(self.total);
        let lo = self.min.min(hi);
        size.clamp(lo as i32, hi as i32) as u16
    }

    pub fn permille(&self, size: u16) -> u16 {
        permille(size, self.total)
    }
}

pub fn permille(size: u16, total: u16) -> u16 {
    if total == 0 {
        return LIMITS.0;
    }
    ((size as u32 * 1000 + total as u32 / 2) / total as u32) as u16
}

fn size_of(total: u16, permille: u16) -> u16 {
    ((total as u32 * permille as u32 + 500) / 1000) as u16
}

/// The size of a first pane: the user's choice (kept inside `min..=max`), or `default`.
pub fn resolve(total: u16, saved: Option<u16>, default: u16, min: u16, max: u16) -> u16 {
    let Some(pm) = saved else { return default };
    let hi = max.min(total);
    let lo = min.min(hi);
    size_of(total, pm).clamp(lo, hi)
}

/// Size of the left pane of a side-by-side split of `area`, registering its divider.
pub fn columns(hits: &mut Hits, d: Divider, area: Rect, saved: Option<u16>, default: u16) -> u16 {
    let max = area.width.saturating_sub(MIN_SECOND);
    let size = resolve(area.width, saved, default, MIN_FIRST, max);
    if size > 0 && size < area.width {
        // both border columns of the seam
        let rect = Rect::new(area.x + size - 1, area.y, 2, area.height);
        hits.add_divider(
            d,
            rect,
            Geom {
                origin: area.x,
                total: area.width,
                size,
                min: MIN_FIRST,
                max,
            },
        );
    }
    size
}

/// Register the divider under a pane `first` that is stacked above another one; `total` is the
/// height of the whole stack.
pub fn rows(hits: &mut Hits, d: Divider, first: Rect, total: u16, max: u16) {
    if first.height == 0 {
        return;
    }
    let rect = Rect::new(first.x, first.y + first.height - 1, first.width, 1);
    hits.add_divider(
        d,
        rect,
        Geom {
            origin: first.y,
            total,
            size: first.height,
            min: MIN_ROWS,
            max,
        },
    );
}

/// A divider being dragged.
#[derive(Clone, Copy, Debug)]
pub struct Resize {
    pub d: Divider,
    pub geom: Geom,
    /// How far the pointer was from the seam when it grabbed, so the divider does not jump.
    pub grab: i32,
    /// The sizes before the drag: nothing is saved when it ends where it began.
    before: Splits,
}

impl App {
    /// The mouse went down on a divider: start dragging it, or reset it on a double click.
    pub fn grab_divider(&mut self, d: Divider, geom: Geom, x: u16, y: u16) {
        let now = Instant::now();
        let double = self
            .last_divider_click
            .is_some_and(|(t, last)| last == d && now.duration_since(t) < DOUBLE_CLICK);
        if double {
            self.last_divider_click = None;
            if self.settings.splits.get(d).is_some() {
                self.settings.splits.reset(d);
                self.save_settings();
            }
            return;
        }
        let pointer = match d.axis() {
            Axis::Columns => x,
            Axis::Rows => y,
        };
        self.resizing = Some(Resize {
            d,
            geom,
            grab: pointer as i32 - (geom.origin + geom.size) as i32,
            before: self.settings.splits,
        });
    }

    pub fn drag_divider(&mut self, x: u16, y: u16) {
        let Some(r) = self.resizing else { return };
        let pointer = match r.d.axis() {
            Axis::Columns => x,
            Axis::Rows => y,
        };
        let size = r.geom.clamp(pointer as i32 - r.grab - r.geom.origin as i32);
        self.settings.splits.set(r.d, r.geom.permille(size));
    }

    /// The button went up: save the new size when the drag changed anything. A press and release
    /// without moving is a click, and two of those in a row reset the divider; a drag never
    /// counts towards that, however quickly the next one follows.
    pub fn drop_divider(&mut self) {
        let Some(r) = self.resizing.take() else {
            return;
        };
        if self.settings.splits == r.before {
            self.last_divider_click = Some((Instant::now(), r.d));
        } else {
            self.last_divider_click = None;
            self.save_settings();
        }
    }

    /// `<` `>` (columns) and `[` `]` (rows): move the divider of the current tab one step.
    pub fn resize_key(&mut self, axis: Axis, dir: i32) {
        let found = Divider::of(self.tab, axis).and_then(|d| Some((d, self.hits.divider(d)?)));
        let Some((d, g)) = found else {
            self.flash_info(match axis {
                Axis::Columns => "There is no side-by-side split to resize here",
                Axis::Rows => "There is no stacked split to resize here (History has one)",
            });
            return;
        };
        let step = (g.total as u32 * KEY_STEP / 1000).max(1) as i32;
        let size = g.clamp(g.size as i32 + dir * step);
        if size == g.size {
            return;
        }
        self.settings.splits.set(d, g.permille(size));
        self.save_settings();
    }

    /// `=`: back to the built-in pane sizes of the current tab.
    pub fn reset_panes(&mut self) {
        if self.settings.splits.tab_is_default(self.tab) {
            self.flash_info("Pane sizes are already the default here");
            return;
        }
        self.settings.splits.reset_tab(self.tab);
        self.save_settings();
        self.flash_info("Pane sizes reset");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_round_trip_through_thousandths() {
        for total in [30u16, 80, 120, 200, 321, 500] {
            for size in 1..total {
                let pm = permille(size, total);
                assert_eq!(size_of(total, pm), size, "size {size} of {total} via {pm}");
            }
        }
        assert_eq!(permille(5, 0), LIMITS.0, "no division by zero");
    }

    #[test]
    fn a_saved_size_is_kept_inside_the_limits_and_the_default_is_left_alone() {
        assert_eq!(resolve(100, None, 36, 14, 80), 36);
        assert_eq!(resolve(100, Some(500), 36, 14, 80), 50);
        assert_eq!(
            resolve(100, Some(60), 36, 14, 80),
            14,
            "never narrower than the minimum"
        );
        assert_eq!(
            resolve(100, Some(950), 36, 14, 80),
            80,
            "the other pane keeps its room"
        );
        // tiny areas must not panic or invert the limits
        for total in 0..40u16 {
            for pm in [50, 400, 950] {
                let size = resolve(
                    total,
                    Some(pm),
                    5,
                    MIN_FIRST,
                    total.saturating_sub(MIN_SECOND),
                );
                assert!(size <= total);
            }
        }
    }

    #[test]
    fn geometry_clamps_a_drag() {
        let g = Geom {
            origin: 10,
            total: 100,
            size: 36,
            min: 14,
            max: 80,
        };
        assert_eq!(g.clamp(-5), 14);
        assert_eq!(g.clamp(40), 40);
        assert_eq!(g.clamp(500), 80);
        let tiny = Geom {
            total: 10,
            max: 0,
            ..g
        };
        assert_eq!(
            tiny.clamp(7),
            0,
            "no room at all gives zero instead of panicking"
        );
    }

    #[test]
    fn splits_are_saved_as_percentages_and_read_back() {
        let mut s = Splits::default();
        assert!(s.is_default() && s.serialize().is_empty());
        s.set(Divider::Changes, 365);
        s.set(Divider::HistoryFiles, 250);
        let text = s.serialize();
        assert_eq!(text, "split_changes = 36.5\nsplit_history_files = 25.0\n");
        let mut back = Splits::default();
        for line in text.lines() {
            let (k, v) = line.split_once('=').unwrap();
            assert!(back.parse(k.trim(), v.trim()));
        }
        assert_eq!(back, s);
    }

    #[test]
    fn junk_values_are_ignored_but_the_key_is_still_recognised() {
        let mut s = Splits::default();
        assert!(!s.parse("mouse", "true"), "not a split");
        for bad in ["wide", "-3", "0", "99", "nan", "inf", ""] {
            assert!(s.parse("split_history", bad));
            assert_eq!(s.get(Divider::History), None, "{bad:?}");
        }
        assert!(s.parse("split_history", "42%"));
        assert_eq!(s.get(Divider::History), Some(420));
    }

    #[test]
    fn set_stays_within_the_limits() {
        let mut s = Splits::default();
        s.set(Divider::Branches, 0);
        assert_eq!(s.get(Divider::Branches), Some(LIMITS.0));
        s.set(Divider::Branches, 5000);
        assert_eq!(s.get(Divider::Branches), Some(LIMITS.1));
    }

    #[test]
    fn every_tab_knows_its_dividers() {
        assert_eq!(
            Divider::of(Tab::Changes, Axis::Columns),
            Some(Divider::Changes)
        );
        assert_eq!(
            Divider::of(Tab::History, Axis::Rows),
            Some(Divider::HistoryFiles)
        );
        assert_eq!(Divider::of(Tab::Changes, Axis::Rows), None);
        let mut s = Splits::default();
        s.set(Divider::History, 300);
        s.set(Divider::HistoryFiles, 300);
        s.set(Divider::Changes, 300);
        s.reset_tab(Tab::History);
        assert_eq!(s.get(Divider::History), None);
        assert_eq!(s.get(Divider::HistoryFiles), None);
        assert_eq!(s.get(Divider::Changes), Some(300), "other tabs keep theirs");
        assert!(s.tab_is_default(Tab::History) && !s.tab_is_default(Tab::Changes));
        s.reset_all();
        assert!(s.is_default());
    }

    #[test]
    fn registering_a_split_covers_both_border_columns_of_the_seam() {
        let mut hits = Hits::default();
        let area = Rect::new(2, 3, 100, 20);
        let w = columns(&mut hits, Divider::Changes, area, None, 36);
        assert_eq!(w, 36);
        let g = hits.divider(Divider::Changes).unwrap();
        assert_eq!((g.origin, g.total, g.size), (2, 100, 36));
        assert_eq!(g.max, 80);
        // columns 37 and 38 are the left pane's last column and the right pane's first
        assert_eq!(
            hits.divider_at(37, 5).map(|(d, _)| d),
            Some(Divider::Changes)
        );
        assert_eq!(
            hits.divider_at(38, 22).map(|(d, _)| d),
            Some(Divider::Changes)
        );
        assert!(hits.divider_at(36, 5).is_none() && hits.divider_at(39, 5).is_none());
        assert!(
            hits.divider_at(37, 23).is_none(),
            "only inside the pane's height"
        );
    }
}
