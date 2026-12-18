//! Mouse support: clicks, double clicks, the wheel and dragging scrollbars.
//!
//! The draw code registers what is where (see `hits.rs`); here a pointer position is looked up
//! and turned into the same state changes the keyboard would make.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::app::{App, Tab};
use crate::hits::{Hit, Pane, track_ratio, track_ratio_x};
use crate::views;

pub const DOUBLE_CLICK: Duration = Duration::from_millis(450);
const WHEEL_STEP: isize = 3;
const HSCROLL_STEP: isize = 6;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

impl App {
    pub fn on_mouse(&mut self, ev: MouseEvent) {
        if !self.settings.mouse || self.input_blocked() {
            return;
        }
        let (x, y) = (ev.column, ev.row);
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => self.mouse_down(x, y),
            MouseEventKind::Drag(MouseButton::Left) => self.mouse_drag(x, y),
            MouseEventKind::Up(MouseButton::Left) => {
                self.drag = None;
                self.drop_divider();
            }
            MouseEventKind::ScrollUp => self.mouse_wheel(x, y, -WHEEL_STEP, ev.modifiers),
            MouseEventKind::ScrollDown => self.mouse_wheel(x, y, WHEEL_STEP, ev.modifiers),
            MouseEventKind::ScrollLeft => self.mouse_hscroll(x, y, -HSCROLL_STEP),
            MouseEventKind::ScrollRight => self.mouse_hscroll(x, y, HSCROLL_STEP),
            // pointer movement and the other buttons do nothing (and must stay cheap)
            _ => return,
        }
        self.sync();
    }

    fn mouse_down(&mut self, x: u16, y: u16) {
        let top = self.hits.at(x, y);
        // the seam between two panes (a scrollbar that sits on it keeps its own clicks)
        if let Some((d, geom)) = self.hits.divider_at(x, y)
            && !matches!(top, Some((_, Hit::Bar(_) | Hit::HBar(_))))
        {
            self.grab_divider(d, geom, x, y);
            return;
        }
        let Some((rect, hit)) = top else {
            return;
        };
        match hit {
            Hit::Backdrop => {
                if self
                    .popup
                    .as_ref()
                    .is_some_and(|p| p.closes_on_outside_click())
                {
                    self.popup = None;
                }
            }
            Hit::Tab(tab) => self.set_tab(tab),
            Hit::Section(i) => {
                if let Some(section) = views::github::Section::ALL.get(i) {
                    views::github::set_section(self, *section);
                }
            }
            Hit::Layout => self.toggle_diff_layout(),
            Hit::Unchanged => self.toggle_unchanged(),
            Hit::CopyHash => match self.tab {
                Tab::History => views::history::copy_hash(self),
                Tab::Branches => views::branches::copy_hash(self),
                _ => {}
            },
            Hit::CopyParent(i) => {
                if self.tab == Tab::History {
                    views::history::copy_parent(self, Some(i));
                }
            }
            Hit::Bar(pane) => {
                self.drag = Some((hit, rect));
                self.scroll_to(pane, track_ratio(rect, y));
            }
            Hit::HBar(pane) => {
                self.drag = Some((hit, rect));
                self.hscroll_to(pane, track_ratio_x(rect, x));
            }
            Hit::Row(pane, index) => self.click_row(pane, index),
            Hit::Area(pane) => self.click_area(pane, y),
        }
    }

    fn mouse_drag(&mut self, x: u16, y: u16) {
        match self.drag {
            Some((Hit::Bar(pane), track)) => self.scroll_to(pane, track_ratio(track, y)),
            Some((Hit::HBar(pane), track)) => self.hscroll_to(pane, track_ratio_x(track, x)),
            _ => {}
        }
        self.drag_divider(x, y);
    }

    /// Two clicks on the same row in quick succession.
    fn is_double_click(&mut self, pane: Pane, index: usize) -> bool {
        let now = Instant::now();
        let double = self.last_click.is_some_and(|(t, p, i)| {
            p == pane && i == index && now.duration_since(t) < DOUBLE_CLICK
        });
        self.last_click = if double {
            None
        } else {
            Some((now, pane, index))
        };
        double
    }

    fn click_row(&mut self, pane: Pane, index: usize) {
        // popups take clicks first
        if matches!(pane, Pane::Switcher | Pane::Menu) {
            if let Some(mut popup) = self.popup.take() {
                let outcome = popup.click_row(index);
                self.finish_popup(popup, outcome);
            }
            return;
        }
        let double = self.is_double_click(pane, index);
        match pane {
            Pane::ChangesList => {
                let last = self.changes.items.len().saturating_sub(1);
                self.changes.selected = index.min(last);
                self.changes.focus = views::changes::Focus::List;
                if double {
                    self.on_key(key(KeyCode::Char(' '))); // stage / unstage
                }
            }
            Pane::HistoryGraph => {
                let last = self.history.commits.len().saturating_sub(1);
                self.history.selected = index.min(last);
                self.history.focus = views::history::Focus::Graph;
                if double {
                    self.on_key(key(KeyCode::Enter)); // zoom into the commit
                }
            }
            Pane::HistoryFiles => {
                self.history.file_sel = index;
                self.history.focus = views::history::Focus::Files;
                if double {
                    self.on_key(key(KeyCode::Enter)); // focus the diff
                }
            }
            Pane::Branches => {
                let last = self.branch_view.items.len().saturating_sub(1);
                self.branch_view.selected = index.min(last);
                if double {
                    self.on_key(key(KeyCode::Enter)); // switch to the branch
                }
            }
            Pane::StashList => {
                let last = self.stashes.len().saturating_sub(1);
                self.stash_view.selected = index.min(last);
                self.stash_view.focus = views::stashes::Focus::List;
                if double {
                    self.on_key(key(KeyCode::Tab)); // look at its diff (popping is a deliberate key)
                }
            }
            Pane::ConflictList => {
                self.conflicts.selected = index;
                self.conflicts.focus = views::conflicts::Focus::List;
                if double {
                    self.on_key(key(KeyCode::Enter));
                }
            }
            Pane::ConflictDoc => {
                self.conflicts.hunk = index;
                self.conflicts.focus = views::conflicts::Focus::Doc;
            }
            Pane::GhList => views::github::click_row(self, index, double),
            Pane::Settings => {
                self.settings_view.selected = index;
                // options and toggles act on a single click, like a checkbox
                if double || views::settings::is_option_row(&self.settings_view, index) {
                    self.on_key(key(KeyCode::Enter));
                }
            }
            _ => {}
        }
        self.sync();
    }

    /// A click on a pane away from its rows: give it the keyboard focus.
    fn click_area(&mut self, pane: Pane, y: u16) {
        match pane {
            Pane::ChangesList => self.changes.focus = views::changes::Focus::List,
            Pane::ChangesDiff => {
                if !self.changes.items.is_empty() {
                    self.changes.focus = views::changes::Focus::Diff;
                    click_diff(&mut self.changes.diff, y);
                }
            }
            Pane::HistoryGraph => self.history.focus = views::history::Focus::Graph,
            Pane::HistoryFiles => self.history.focus = views::history::Focus::Files,
            Pane::HistoryDiff => {
                self.history.focus = views::history::Focus::Diff;
                click_diff(&mut self.history.diff, y);
            }
            Pane::StashList => self.stash_view.focus = views::stashes::Focus::List,
            Pane::StashDiff => {
                if !self.stashes.is_empty() {
                    self.stash_view.focus = views::stashes::Focus::Diff;
                    click_diff(&mut self.stash_view.diff, y);
                }
            }
            Pane::ConflictList => self.conflicts.focus = views::conflicts::Focus::List,
            Pane::ConflictDoc if self.conflicts.doc.is_some() => {
                self.conflicts.focus = views::conflicts::Focus::Doc;
            }
            Pane::GhList | Pane::GhText | Pane::GhDiff => views::github::click_pane(self, pane, y),
            _ => {}
        }
    }

    /// Move a pane's viewport to `ratio` (0.0 top .. 1.0 bottom): scrollbar click or drag.
    pub fn scroll_to(&mut self, pane: Pane, ratio: f64) {
        match pane {
            Pane::ChangesList => self.changes.scroll.set_ratio(ratio),
            Pane::HistoryGraph => self.history.graph_scroll.set_ratio(ratio),
            Pane::HistoryFiles => self.history.files_scroll.set_ratio(ratio),
            Pane::Branches => self.branch_view.scroll.set_ratio(ratio),
            Pane::StashList => self.stash_view.scroll.set_ratio(ratio),
            Pane::ConflictList => self.conflicts.list_scroll.set_ratio(ratio),
            Pane::Settings => self.settings_view.scroll.set_ratio(ratio),
            Pane::GhList | Pane::GhText | Pane::GhDiff => {
                views::github::scroll_to(self, pane, ratio)
            }
            Pane::ChangesDiff => self.changes.diff.set_scroll_ratio(ratio),
            Pane::HistoryDiff => self.history.diff.set_scroll_ratio(ratio),
            Pane::StashDiff => self.stash_view.diff.set_scroll_ratio(ratio),
            Pane::ConflictDoc => {
                let max = self
                    .conflicts
                    .doc_total
                    .saturating_sub(self.conflicts.height);
                self.conflicts.scroll = (ratio.clamp(0.0, 1.0) * max as f64).round() as usize;
            }
            _ => {}
        }
    }

    /// Move a diff sideways to `ratio` (0.0 left .. 1.0 right): sideways scrollbar click or drag.
    fn hscroll_to(&mut self, pane: Pane, ratio: f64) {
        match pane {
            Pane::ChangesDiff => self.changes.diff.set_hscroll_ratio(ratio),
            Pane::HistoryDiff => self.history.diff.set_hscroll_ratio(ratio),
            Pane::StashDiff => self.stash_view.diff.set_hscroll_ratio(ratio),
            Pane::GhDiff => self.github.pulls.diff.set_hscroll_ratio(ratio),
            _ => {}
        }
    }

    fn mouse_wheel(&mut self, x: u16, y: u16, delta: isize, mods: KeyModifiers) {
        let Some((_, hit)) = self.hits.at(x, y) else {
            return;
        };
        let Some(pane) = hit.pane() else { return };
        // terminals often keep Shift+wheel for themselves, so Alt+wheel does the same
        if mods.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) {
            self.mouse_hscroll(x, y, delta * 2);
            return;
        }
        match pane {
            Pane::ChangesList => self.changes.scroll.by(delta),
            Pane::HistoryGraph => {
                self.history.graph_scroll.by(delta);
                views::history::maybe_load_more(self);
            }
            Pane::HistoryFiles => self.history.files_scroll.by(delta),
            Pane::Branches => self.branch_view.scroll.by(delta),
            Pane::StashList => self.stash_view.scroll.by(delta),
            Pane::ConflictList => self.conflicts.list_scroll.by(delta),
            Pane::Settings => self.settings_view.scroll.by(delta),
            Pane::GhList | Pane::GhText | Pane::GhDiff => views::github::wheel(self, pane, delta),
            Pane::ChangesDiff => self.changes.diff.scroll_by(delta),
            Pane::HistoryDiff => self.history.diff.scroll_by(delta),
            Pane::StashDiff => self.stash_view.diff.scroll_by(delta),
            Pane::ConflictDoc => {
                let max = self
                    .conflicts
                    .doc_total
                    .saturating_sub(self.conflicts.height) as isize;
                self.conflicts.scroll =
                    (self.conflicts.scroll as isize + delta).clamp(0, max) as usize;
            }
            Pane::Switcher | Pane::Menu | Pane::Help | Pane::Message => {
                if let Some(p) = self.popup.as_mut() {
                    p.wheel(delta);
                }
            }
            Pane::Dialog => {}
        }
    }

    fn mouse_hscroll(&mut self, x: u16, y: u16, delta: isize) {
        let Some((_, hit)) = self.hits.at(x, y) else {
            return;
        };
        match hit.pane() {
            Some(Pane::ChangesDiff) => self.changes.diff.hscroll_by(delta),
            Some(Pane::HistoryDiff) => self.history.diff.hscroll_by(delta),
            Some(Pane::StashDiff) => self.stash_view.diff.hscroll_by(delta),
            Some(Pane::GhDiff) => self.github.pulls.diff.hscroll_by(delta),
            _ => {}
        }
    }
}

/// Select the hunk under screen row `y`.
pub fn click_diff(diff: &mut crate::diffview::DiffView, y: u16) {
    let inner = diff.inner;
    if y >= inner.y && y < inner.y + inner.height {
        diff.click_row((y - inner.y) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Action;
    use crate::app::Tab;
    use crate::git::testutil::TestRepo;
    use crate::popup::{ConfirmPopup, MenuPopup, Popup};
    use crate::settings::{DiffLayout, Settings, Unchanged};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::MouseEvent;
    use ratatui::layout::Rect;

    fn draw(app: &mut App, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| crate::ui::draw(f, app)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn at(app: &App, hit: Hit) -> Rect {
        app.hits
            .find(hit)
            .unwrap_or_else(|| panic!("{hit:?} is not on screen"))
    }

    fn mouse(app: &mut App, kind: MouseEventKind, x: u16, y: u16, modifiers: KeyModifiers) {
        app.on_mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers,
        });
    }

    fn click_at(app: &mut App, x: u16, y: u16) {
        mouse(
            app,
            MouseEventKind::Down(MouseButton::Left),
            x,
            y,
            KeyModifiers::NONE,
        );
        mouse(
            app,
            MouseEventKind::Up(MouseButton::Left),
            x,
            y,
            KeyModifiers::NONE,
        );
    }

    fn click(app: &mut App, hit: Hit) {
        let r = at(app, hit);
        click_at(app, r.x + r.width / 2, r.y + r.height / 2);
    }

    fn wheel(app: &mut App, hit: Hit, down: bool, times: usize) {
        let r = at(app, hit);
        let kind = if down {
            MouseEventKind::ScrollDown
        } else {
            MouseEventKind::ScrollUp
        };
        for _ in 0..times {
            mouse(app, kind, r.x + 1, r.y, KeyModifiers::NONE);
        }
    }

    fn key(app: &mut App, c: char) {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }

    /// 40 untracked files and one modified file with three separate changes.
    fn busy_repo() -> (TestRepo, App) {
        let r = TestRepo::new();
        let base: Vec<String> = (1..=90).map(|i| format!("line {i}")).collect();
        r.commit_file("a.txt", &(base.join("\n") + "\n"), "init");
        let mut edited = base.clone();
        for n in [10, 45, 80] {
            edited[n - 1] = format!("CHANGED {n}");
        }
        r.write("a.txt", &(edited.join("\n") + "\n"));
        for i in 0..40 {
            r.write(&format!("many/f{i:02}.txt"), "x\n");
        }
        let app = App::new(r.git.clone());
        (r, app)
    }

    /// Put a line much wider than any diff pane at the top of `a.txt`, so there is text to scroll to.
    fn add_wide_line(app: &mut App) {
        let path = app.git.root.join("a.txt");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{}ZZEND\n{text}", "wide ".repeat(80))).unwrap();
        app.refresh_all();
    }

    fn select_a_txt(app: &mut App) {
        app.changes.selected = app
            .changes
            .items
            .iter()
            .position(|i| i.path == "a.txt")
            .unwrap();
        app.sync();
    }

    #[test]
    fn clicking_a_tab_switches_to_it() {
        let (_r, mut app) = busy_repo();
        draw(&mut app, 120, 30);
        for tab in [
            Tab::History,
            Tab::Settings,
            Tab::Branches,
            Tab::Changes,
            Tab::Stashes,
        ] {
            click(&mut app, Hit::Tab(tab));
            assert_eq!(app.tab, tab);
            draw(&mut app, 120, 30);
        }
    }

    #[test]
    fn click_selects_and_double_click_stages() {
        let (r, mut app) = busy_repo();
        draw(&mut app, 120, 30);
        click(&mut app, Hit::Row(Pane::ChangesList, 3));
        assert_eq!(app.changes.selected, 3);
        assert_eq!(app.status.staged_count(), 0, "a single click only selects");
        click(&mut app, Hit::Row(Pane::ChangesList, 3));
        assert_eq!(
            app.status.staged_count(),
            1,
            "the second click is a double click"
        );
        assert!(
            r.git
                .run(["diff", "--cached", "--name-only"])
                .unwrap()
                .lines()
                .count()
                == 1
        );

        // two clicks on different rows are not a double click
        draw(&mut app, 120, 30);
        click(&mut app, Hit::Row(Pane::ChangesList, 5));
        click(&mut app, Hit::Row(Pane::ChangesList, 6));
        assert_eq!(app.status.staged_count(), 1);
    }

    #[test]
    fn the_wheel_scrolls_the_viewport_and_leaves_the_selection_alone() {
        let (_r, mut app) = busy_repo();
        draw(&mut app, 120, 24);
        let selected = app.changes.selected;
        assert_eq!(app.changes.scroll.offset, 0);
        wheel(&mut app, Hit::Area(Pane::ChangesList), true, 4);
        assert_eq!(app.changes.scroll.offset, 12, "three rows per notch");
        draw(&mut app, 120, 24);
        assert_eq!(
            app.changes.scroll.offset, 12,
            "drawing does not snap back to the selection"
        );
        assert_eq!(app.changes.selected, selected);

        // the first visible file can now be clicked directly
        let screen = draw(&mut app, 120, 24);
        assert!(
            screen.contains("many/f1") && !screen.contains("a.txt (unstaged)  "),
            "{screen}"
        );

        // moving the selection with the keyboard brings the viewport back
        key(&mut app, 'j');
        draw(&mut app, 120, 24);
        assert!(app.changes.scroll.offset <= app.changes.scroll.total);
        wheel(&mut app, Hit::Area(Pane::ChangesList), false, 50);
        assert_eq!(app.changes.scroll.offset, 0, "clamped at the top");
        wheel(&mut app, Hit::Area(Pane::ChangesList), true, 500);
        assert_eq!(
            app.changes.scroll.offset,
            app.changes.scroll.max_offset(),
            "and at the bottom"
        );
    }

    #[test]
    fn scrollbars_are_drawn_only_when_needed_and_can_be_dragged() {
        let (_r, mut app) = busy_repo();
        let screen = draw(&mut app, 120, 24);
        assert!(
            screen.contains('█'),
            "the long file list has a scrollbar:\n{screen}"
        );
        let bar = at(&app, Hit::Bar(Pane::ChangesList));

        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            bar.x,
            bar.y + bar.height - 1,
            KeyModifiers::NONE,
        );
        assert_eq!(
            app.changes.scroll.offset,
            app.changes.scroll.max_offset(),
            "click at the bottom of the track"
        );
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            bar.x,
            bar.y + bar.height / 2,
            KeyModifiers::NONE,
        );
        let mid = app.changes.scroll.offset;
        assert!(
            mid > 0 && mid < app.changes.scroll.max_offset(),
            "dragged to the middle: {mid}"
        );
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            bar.x,
            bar.y,
            KeyModifiers::NONE,
        );
        assert_eq!(app.changes.scroll.offset, 0);
        mouse(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            bar.x,
            bar.y,
            KeyModifiers::NONE,
        );
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            bar.x,
            bar.y + 5,
            KeyModifiers::NONE,
        );
        assert_eq!(
            app.changes.scroll.offset, 0,
            "after release dragging does nothing"
        );

        // a short list needs no scrollbar
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.write("a.txt", "2\n");
        let mut small = App::new(r.git.clone());
        draw(&mut small, 120, 24);
        assert!(small.hits.find(Hit::Bar(Pane::ChangesList)).is_none());
    }

    #[test]
    fn clicking_in_the_diff_focuses_it_and_selects_the_hunk_under_the_pointer() {
        let (_r, mut app) = busy_repo();
        // put the modified file first
        app.changes.selected = app
            .changes
            .items
            .iter()
            .position(|i| i.path == "a.txt")
            .unwrap();
        app.sync();
        draw(&mut app, 120, 40);
        assert_eq!(app.changes.diff.diff.hunks.len(), 3);
        let diff = at(&app, Hit::Area(Pane::ChangesDiff));
        // find the screen row of the third hunk's header
        let third = app.changes.diff.diff.hunks[2].start;
        let y = diff.y + 1 + (third - app.changes.diff.scroll) as u16;
        click_at(&mut app, diff.x + 5, y);
        assert_eq!(app.changes.focus, crate::views::changes::Focus::Diff);
        assert_eq!(app.changes.diff.hunk, 2);

        // clicking the file list takes the focus back
        click(&mut app, Hit::Row(Pane::ChangesList, 0));
        assert_eq!(app.changes.focus, crate::views::changes::Focus::List);
    }

    #[test]
    fn diff_chips_toggle_the_global_settings() {
        let (_r, mut app) = busy_repo();
        app.changes.selected = app
            .changes
            .items
            .iter()
            .position(|i| i.path == "a.txt")
            .unwrap();
        app.sync();
        let screen = draw(&mut app, 130, 30);
        assert!(
            screen.contains("w unified") && screen.contains("z folded"),
            "{screen}"
        );

        click(&mut app, Hit::Layout);
        assert_eq!(app.settings.diff_layout, DiffLayout::SideBySide);
        click(&mut app, Hit::Unchanged);
        assert_eq!(app.settings.unchanged, Unchanged::Full);
        let screen = draw(&mut app, 130, 30);
        assert!(
            screen.contains("w side-by-side") && screen.contains("z full file"),
            "{screen}"
        );

        // global: every other diff in every tab uses the same options
        assert_eq!(app.view_opts().layout, DiffLayout::SideBySide);
        assert_eq!(app.history.diff.group_context, Some(3));
        assert_eq!(app.stash_view.diff.group_context, Some(3));
        app.set_tab(Tab::History);
        let screen = draw(&mut app, 200, 30);
        assert!(
            screen.contains("w side-by-side"),
            "history shows the same chips:\n{screen}"
        );
        click(&mut app, Hit::Layout);
        assert_eq!(app.settings.diff_layout, DiffLayout::Unified);
        app.set_tab(Tab::Changes);
        assert!(draw(&mut app, 130, 30).contains("w unified"));
    }

    #[test]
    fn wheel_over_a_diff_scrolls_it_and_shift_wheel_goes_sideways() {
        let (_r, mut app) = busy_repo();
        add_wide_line(&mut app);
        app.changes.selected = app
            .changes
            .items
            .iter()
            .position(|i| i.path == "a.txt")
            .unwrap();
        app.sync();
        draw(&mut app, 120, 14);
        let before = app.changes.diff.scroll;
        wheel(&mut app, Hit::Area(Pane::ChangesDiff), true, 2);
        assert_eq!(app.changes.diff.scroll, before + 6);
        let diff = at(&app, Hit::Area(Pane::ChangesDiff));
        mouse(
            &mut app,
            MouseEventKind::ScrollDown,
            diff.x + 2,
            diff.y + 2,
            KeyModifiers::SHIFT,
        );
        assert!(app.changes.diff.hscroll > 0);
        mouse(
            &mut app,
            MouseEventKind::ScrollRight,
            diff.x + 2,
            diff.y + 2,
            KeyModifiers::NONE,
        );
        let h = app.changes.diff.hscroll;
        mouse(
            &mut app,
            MouseEventKind::ScrollLeft,
            diff.x + 2,
            diff.y + 2,
            KeyModifiers::NONE,
        );
        assert!(app.changes.diff.hscroll < h);
        // dragging the diff's own scrollbar
        let bar = at(&app, Hit::Bar(Pane::ChangesDiff));
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            bar.x,
            bar.y,
            KeyModifiers::NONE,
        );
        assert_eq!(app.changes.diff.scroll, 0);
    }

    #[test]
    fn a_long_line_gets_a_sideways_scrollbar_that_can_be_clicked_and_dragged() {
        let (_r, mut app) = busy_repo();
        select_a_txt(&mut app);
        draw(&mut app, 120, 14);
        assert!(
            app.hits.find(Hit::HBar(Pane::ChangesDiff)).is_none(),
            "nothing is cut off yet, so no bar"
        );
        let shown = app.changes.diff.max_hscroll;
        assert_eq!(shown, 0);

        add_wide_line(&mut app);
        select_a_txt(&mut app);
        draw(&mut app, 120, 14);
        let bar = at(&app, Hit::HBar(Pane::ChangesDiff));
        let diff = at(&app, Hit::Area(Pane::ChangesDiff));
        assert_eq!(bar.y, diff.y + diff.height - 1, "on the bottom border");
        assert!(app.changes.diff.max_hscroll > 100, "the line is 400 wide");

        // a click at the right end jumps to the end, at the left end back to the start
        assert!(!draw(&mut app, 120, 14).contains("ZZEND"));
        click_at(&mut app, bar.x + bar.width - 1, bar.y);
        assert_eq!(app.changes.diff.hscroll, app.changes.diff.max_hscroll);
        let screen = draw(&mut app, 120, 14);
        assert!(
            screen.contains("wide ZZEND"),
            "the end of the line is visible:\n{screen}"
        );
        click_at(&mut app, bar.x, bar.y);
        assert_eq!(app.changes.diff.hscroll, 0);

        // dragging follows the pointer, also when it leaves the track
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            bar.x,
            bar.y,
            KeyModifiers::NONE,
        );
        assert!(app.drag.is_some(), "the bar was grabbed");
        drag(&mut app, bar.x + bar.width / 2, bar.y - 3);
        let half = app.changes.diff.hscroll;
        let max = app.changes.diff.max_hscroll;
        assert!(half > 0 && half < max, "{half} of {max}");
        drag(&mut app, bar.x + bar.width + 10, bar.y);
        assert_eq!(app.changes.diff.hscroll, max);
        mouse(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            bar.x,
            bar.y,
            KeyModifiers::NONE,
        );
        assert!(app.drag.is_none());
    }

    #[test]
    fn sideways_scrolling_stops_at_the_end_of_the_text() {
        let (_r, mut app) = busy_repo();
        add_wide_line(&mut app);
        select_a_txt(&mut app);
        draw(&mut app, 120, 14);
        let diff = at(&app, Hit::Area(Pane::ChangesDiff));
        // Alt+wheel works where the terminal keeps Shift+wheel for itself
        for _ in 0..200 {
            mouse(
                &mut app,
                MouseEventKind::ScrollDown,
                diff.x + 2,
                diff.y + 2,
                KeyModifiers::ALT,
            );
        }
        let max = app.changes.diff.max_hscroll;
        assert!(max > 0);
        assert_eq!(
            app.changes.diff.hscroll, max,
            "no scrolling into blank space"
        );
        for _ in 0..200 {
            mouse(
                &mut app,
                MouseEventKind::ScrollLeft,
                diff.x + 2,
                diff.y + 2,
                KeyModifiers::NONE,
            );
        }
        assert_eq!(app.changes.diff.hscroll, 0);
    }

    #[test]
    fn history_rows_files_and_scrollbar_react_to_the_mouse() {
        let r = TestRepo::new();
        for i in 0..60 {
            r.commit_file(
                &format!("f{i}.txt"),
                &format!("{i}\n"),
                &format!("commit {i}"),
            );
        }
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::History);
        draw(&mut app, 140, 24);

        click(&mut app, Hit::Row(Pane::HistoryGraph, 4));
        assert_eq!(app.history.selected, 4);
        assert_eq!(app.history.focus, crate::views::history::Focus::Graph);
        let c = crate::views::history::selected_commit(&app.history).unwrap();
        assert_eq!(c.subject, "commit 55");
        assert_eq!(
            app.history.detail.as_ref().unwrap().files.len(),
            1,
            "details follow the click"
        );

        wheel(&mut app, Hit::Area(Pane::HistoryGraph), true, 3);
        assert_eq!(app.history.graph_scroll.offset, 9);
        assert_eq!(app.history.selected, 4, "the wheel only scrolls");

        click(&mut app, Hit::Row(Pane::HistoryFiles, 1));
        assert_eq!(app.history.file_sel, 1);
        assert_eq!(app.history.focus, crate::views::history::Focus::Files);

        // double click a commit: zoom
        draw(&mut app, 140, 24);
        click(&mut app, Hit::Row(Pane::HistoryGraph, 4));
        click(&mut app, Hit::Row(Pane::HistoryGraph, 4));
        assert!(app.history.zoom);
    }

    /// Screen column and row where `needle` starts.
    fn find_on_screen(screen: &str, needle: &str) -> (u16, u16) {
        for (y, line) in screen.lines().enumerate() {
            if let Some(byte) = line.find(needle) {
                return (line[..byte].chars().count() as u16, y as u16);
            }
        }
        panic!("{needle:?} is not on screen:\n{screen}");
    }

    /// What the last click or key put on the clipboard: the full hash and the message.
    fn took(app: &mut App) -> (Option<String>, Option<String>) {
        let flash = app.flash.take().map(|f| f.text);
        (crate::util::take_copied(), flash)
    }

    /// What `took` gives when `hash` was copied as `what` ("commit ", "parent 2 "): the message
    /// names the whole hash.
    fn put(what: &str, hash: &str) -> (Option<String>, Option<String>) {
        let msg = format!("Copied {what}{hash} (needs a terminal with OSC 52 support)");
        (Some(hash.to_string()), Some(msg))
    }

    const NOTHING: (Option<String>, Option<String>) = (None, None);

    #[test]
    fn clicking_the_hash_or_the_chip_in_the_history_details_copies_the_commit_hash() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "first");
        r.commit_file("b.txt", "2\n", "second");
        let head = r.git.run(["rev-parse", "HEAD"]).unwrap().trim().to_string();
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::History);
        let screen = draw(&mut app, 140, 30);
        took(&mut app);

        // the chip sits on the top border of the details, beside "Commit <short>"
        let chip = at(&app, Hit::CopyHash);
        let row = screen.lines().nth(chip.y as usize).unwrap();
        assert!(
            row.contains(&format!("Commit {}", &head[..7])) && row.contains("y copy hash"),
            "{screen}"
        );
        click(&mut app, Hit::CopyHash);
        assert_eq!(took(&mut app), put("commit ", &head), "chip");

        // so does the hash itself, but not the word before it or what follows it
        let (x, y) = find_on_screen(&screen, &format!("commit {head}"));
        click_at(&mut app, x + 2, y);
        assert_eq!(took(&mut app), NOTHING, "the label is not the hash");
        click_at(&mut app, x + 7 + 20, y);
        assert_eq!(took(&mut app), put("commit ", &head), "hash");
        click_at(&mut app, x + 7 + head.len() as u16, y);
        assert_eq!(took(&mut app), NOTHING, "one column past the hash");

        // the zoomed details have it too
        app.history.zoom = true;
        draw(&mut app, 140, 30);
        click(&mut app, Hit::CopyHash);
        assert_eq!(took(&mut app), put("commit ", &head), "zoom");
    }

    #[test]
    fn the_history_chip_follows_the_selected_commit_and_gives_way_in_a_narrow_pane() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "first");
        r.commit_file("b.txt", "2\n", "second");
        let first = r
            .git
            .run(["rev-parse", "HEAD~1"])
            .unwrap()
            .trim()
            .to_string();
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::History);
        draw(&mut app, 140, 30);
        click(&mut app, Hit::Row(Pane::HistoryGraph, 1));
        draw(&mut app, 140, 30);
        took(&mut app);
        click(&mut app, Hit::CopyHash);
        assert_eq!(took(&mut app), put("commit ", &first));

        // no room beside the title: no chip and no dead click target, the `y` key remains
        draw(&mut app, 60, 30);
        assert!(app.hits.find(Hit::CopyHash).is_none());
        key(&mut app, 'y');
        assert_eq!(took(&mut app), put("commit ", &first));
    }

    #[test]
    fn clicking_the_hash_or_the_chip_in_the_branch_details_copies_the_commit_hash() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.sh(&["branch", "topic"]);
        let head = r.git.run(["rev-parse", "HEAD"]).unwrap().trim().to_string();
        let short = r.git.run(["rev-parse", "--short", "HEAD"]).unwrap();
        let short = short.trim();
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::Branches);
        let screen = draw(&mut app, 120, 24);
        took(&mut app);

        let chip = at(&app, Hit::CopyHash);
        let row = screen.lines().nth(chip.y as usize).unwrap();
        assert!(
            row.contains("Details") && row.contains("y copy hash"),
            "{screen}"
        );
        click(&mut app, Hit::CopyHash);
        assert_eq!(took(&mut app), put("commit ", &head), "chip");

        let (x, y) = find_on_screen(&screen, &format!("{short} init"));
        click_at(&mut app, x + 2, y);
        assert_eq!(took(&mut app), put("commit ", &head), "hash");
        click_at(&mut app, x + short.len() as u16 + 2, y);
        assert_eq!(took(&mut app), NOTHING, "the subject beside it is no hash");
        assert_eq!(
            app.branch_view.selected, 0,
            "copying does not move the selection"
        );
    }

    #[test]
    fn clicking_a_parent_in_the_history_details_copies_its_full_hash() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "first");
        r.sh(&["switch", "-q", "-c", "feature"]);
        r.commit_file("b.txt", "b\n", "feature work");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("c.txt", "c\n", "main work");
        r.sh(&["merge", "-q", "--no-ff", "--no-edit", "feature"]);
        let rev = |s: &str| r.git.run(["rev-parse", s]).unwrap().trim().to_string();
        let (p1, p2, root) = (rev("HEAD^1"), rev("HEAD^2"), rev("HEAD^1^"));
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::History);

        // the merge: two parents side by side after "Parents " (8 columns), 7 wide each
        let screen = draw(&mut app, 140, 30);
        took(&mut app);
        let (x, y) = find_on_screen(&screen, &format!("Parents {} {}", &p1[..7], &p2[..7]));
        click_at(&mut app, x + 8 + 3, y);
        assert_eq!(took(&mut app), put("parent 1 ", &p1), "first parent");
        click_at(&mut app, x + 8 + 8 + 3, y);
        assert_eq!(took(&mut app), put("parent 2 ", &p2), "second parent");
        click_at(&mut app, x + 8 + 7, y);
        assert_eq!(took(&mut app), NOTHING, "the gap between them");
        click_at(&mut app, x + 2, y);
        assert_eq!(took(&mut app), NOTHING, "the word 'Parents'");
        click_at(&mut app, x + 8 + 8 + 7 + 2, y);
        assert_eq!(took(&mut app), NOTHING, "past the last one, at '(merge)'");

        // an ordinary commit has just the one, which is not numbered
        let at = |app: &App, subject: &str| {
            app.history
                .commits
                .iter()
                .position(|c| c.subject == subject)
                .unwrap()
        };
        app.history.selected = at(&app, "main work");
        app.sync();
        let screen = draw(&mut app, 140, 30);
        let (x, y) = find_on_screen(&screen, &format!("Parents {}", &root[..7]));
        click_at(&mut app, x + 8, y);
        assert_eq!(took(&mut app), put("parent ", &root));

        // the first commit has no parents line and nothing to click
        app.history.selected = at(&app, "first");
        app.sync();
        let screen = draw(&mut app, 140, 30);
        assert!(!screen.contains("Parents "), "{screen}");
        assert!(app.hits.find(Hit::CopyParent(0)).is_none());
    }

    #[test]
    fn branch_details_without_a_selection_have_nothing_to_copy() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::Branches);
        app.exec(Action::BranchFilter("no such branch".into()));
        draw(&mut app, 120, 24);
        assert!(app.hits.find(Hit::CopyHash).is_none());
    }

    #[test]
    fn branches_stashes_and_settings_rows_are_clickable() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.sh(&["branch", "topic"]);
        r.write("a.txt", "2\n");
        r.sh(&["stash", "push", "-m", "one"]);
        r.write("a.txt", "3\n");
        r.sh(&["stash", "push", "-m", "two"]);
        let mut app = App::new(r.git.clone());

        app.set_tab(Tab::Branches);
        draw(&mut app, 120, 24);
        let topic = app
            .branch_view
            .items
            .iter()
            .position(|&i| app.branches[i].name == "topic")
            .unwrap();
        click(&mut app, Hit::Row(Pane::Branches, topic));
        assert_eq!(app.branch_view.selected, topic);
        click(&mut app, Hit::Row(Pane::Branches, topic)); // double click switches
        assert_eq!(app.status.branch.head.as_deref(), Some("topic"));

        app.set_tab(Tab::Stashes);
        draw(&mut app, 120, 24);
        click(&mut app, Hit::Row(Pane::StashList, 1));
        assert_eq!(app.stash_view.selected, 1);
        click(&mut app, Hit::Row(Pane::StashList, 1));
        assert_eq!(app.stash_view.focus, crate::views::stashes::Focus::Diff);
        assert_eq!(
            app.stashes.len(),
            2,
            "double click never pops or drops anything"
        );

        app.set_tab(Tab::Settings);
        draw(&mut app, 120, 30);
        let rows = crate::views::settings::rows(&app.settings_view);
        let layout = rows
            .iter()
            .position(|r| *r == crate::views::settings::Row::Layout)
            .unwrap();
        click(&mut app, Hit::Row(Pane::Settings, layout));
        assert_eq!(
            app.settings.diff_layout,
            DiffLayout::SideBySide,
            "an option toggles on one click"
        );
        let name = rows
            .iter()
            .position(|r| matches!(r, crate::views::settings::Row::Identity(..)))
            .unwrap();
        draw(&mut app, 120, 30);
        click(&mut app, Hit::Row(Pane::Settings, name));
        assert!(
            app.popup.is_none(),
            "an identity row only selects on a single click"
        );
        click(&mut app, Hit::Row(Pane::Settings, name));
        assert!(
            matches!(app.popup, Some(Popup::Input(_))),
            "and edits on a double click"
        );
    }

    #[test]
    fn conflict_hunks_can_be_clicked_and_the_document_scrolled() {
        let r = TestRepo::new();
        let base: Vec<String> = (1..=60).map(|i| format!("line {i}")).collect();
        r.commit_file("f.txt", &(base.join("\n") + "\n"), "base");
        r.sh(&["switch", "-q", "-c", "feat"]);
        let mut a = base.clone();
        a[4] = "FEAT 5".into();
        a[50] = "FEAT 51".into();
        r.commit_file("f.txt", &(a.join("\n") + "\n"), "feat");
        r.sh(&["switch", "-q", "main"]);
        let mut b = base.clone();
        b[4] = "MAIN 5".into();
        b[50] = "MAIN 51".into();
        r.commit_file("f.txt", &(b.join("\n") + "\n"), "main");
        r.git
            .exec(["merge", "--no-edit", "feat"], None, false)
            .unwrap();
        let mut app = App::new(r.git.clone());
        assert_eq!(app.tab, Tab::Conflicts);
        draw(&mut app, 120, 24);
        click(&mut app, Hit::Row(Pane::ConflictList, 0));
        assert_eq!(app.conflicts.focus, crate::views::conflicts::Focus::List);

        wheel(&mut app, Hit::Area(Pane::ConflictDoc), true, 2);
        assert_eq!(app.conflicts.scroll, 6);
        draw(&mut app, 120, 24);
        let rows_start = app.conflicts.doc.as_ref().unwrap().doc.conflict_count();
        assert_eq!(rows_start, 2);
        // click the second conflict if it is on screen, otherwise scroll down to it first
        wheel(&mut app, Hit::Area(Pane::ConflictDoc), true, 12);
        draw(&mut app, 120, 24);
        click(&mut app, Hit::Row(Pane::ConflictDoc, 1));
        assert_eq!(app.conflicts.hunk, 1);
        assert_eq!(app.conflicts.focus, crate::views::conflicts::Focus::Doc);
        let bar = at(&app, Hit::Bar(Pane::ConflictDoc));
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            bar.x,
            bar.y,
            KeyModifiers::NONE,
        );
        assert_eq!(app.conflicts.scroll, 0);
    }

    #[test]
    fn popups_react_to_clicks_and_the_wheel() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        for i in 0..30 {
            r.sh(&["branch", &format!("topic-{i:02}")]);
        }
        let mut app = App::new(r.git.clone());

        // branch switcher: click a row to switch, click outside to dismiss
        key(&mut app, 'b');
        draw(&mut app, 110, 24);
        wheel(&mut app, Hit::Area(Pane::Switcher), true, 3);
        assert!(draw(&mut app, 110, 24).contains("topic-"));
        click(&mut app, Hit::Row(Pane::Switcher, 5));
        assert!(app.popup.is_none());
        assert_ne!(
            app.status.branch.head.as_deref(),
            Some("main"),
            "clicking a branch switched to it"
        );

        key(&mut app, 'b');
        draw(&mut app, 110, 24);
        click_at(&mut app, 0, 0); // outside the popup
        assert!(app.popup.is_none());

        // dialogs that hold typed text ignore outside clicks
        app.popup = Some(Popup::Input(crate::popup::InputPopup::new(
            "t",
            "",
            "keep me",
            Action::OpenRepo,
        )));
        draw(&mut app, 110, 24);
        click_at(&mut app, 0, 0);
        assert!(matches!(app.popup, Some(Popup::Input(_))));
        app.popup = Some(Popup::Confirm(ConfirmPopup::new("t", "m", Action::Quit)));
        draw(&mut app, 110, 24);
        click_at(&mut app, 0, 0);
        assert!(matches!(app.popup, Some(Popup::Confirm(_))));

        // the screen below does not react while a popup is open
        app.popup = None;
        app.set_tab(Tab::Changes);
        app.popup = Some(Popup::Confirm(ConfirmPopup::new("t", "m", Action::Quit)));
        draw(&mut app, 110, 24);
        let tab = app
            .hits
            .find(Hit::Tab(Tab::History))
            .expect("the tab is drawn");
        let under_pointer = app.hits.at(tab.x, tab.y).map(|(_, h)| h);
        assert_eq!(
            under_pointer,
            Some(Hit::Backdrop),
            "the popup layer covers the tab bar"
        );
        click_at(&mut app, tab.x, tab.y);
        assert_eq!(app.tab, Tab::Changes, "so clicking it does nothing");

        // menus choose on click
        app.popup = Some(Popup::Menu(MenuPopup::new(
            "pick",
            vec![
                ("first".into(), Action::Quit),
                ("second".into(), Action::Quit),
            ],
        )));
        draw(&mut app, 110, 24);
        click(&mut app, Hit::Row(Pane::Menu, 1));
        assert!(app.popup.is_none());
        assert!(app.should_quit);

        // help scrolls with the wheel and has a scrollbar
        let mut app = App::new(r.git.clone());
        key(&mut app, '?');
        let screen = draw(&mut app, 130, 50);
        assert!(
            screen.contains('█'),
            "help is longer than the window:\n{screen}"
        );
        wheel(&mut app, Hit::Area(Pane::Help), true, 2);
        match &app.popup {
            Some(Popup::Help(h)) => assert_eq!(h.scroll, 6),
            _ => panic!("help should still be open"),
        }
        click_at(&mut app, 0, 0);
        assert!(app.popup.is_none(), "an outside click closes the help");
    }

    #[test]
    fn mouse_can_be_switched_off() {
        let (_r, mut app) = busy_repo();
        draw(&mut app, 120, 30);
        let mut s = app.settings.clone();
        s.mouse = false;
        app.update_settings(s);
        assert_eq!(
            app.mouse_request.take(),
            Some(false),
            "the main loop is told to release the mouse"
        );
        click(&mut app, Hit::Tab(Tab::History));
        assert_eq!(app.tab, Tab::Changes, "events are ignored");

        let mut s = app.settings.clone();
        s.mouse = true;
        app.update_settings(s);
        assert_eq!(app.mouse_request.take(), Some(true));
        click(&mut app, Hit::Tab(Tab::History));
        assert_eq!(app.tab, Tab::History);

        // the toggle lives in the settings tab and is saved
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.conf");
        let mut with_file = App::new_with(app.git.clone(), Settings::default(), Some(path.clone()));
        with_file.jobs.enabled = false;
        let mut s = with_file.settings.clone();
        s.mouse = false;
        with_file.update_settings(s);
        assert!(!Settings::load(&path).mouse);
    }

    #[test]
    fn stray_pointer_events_are_harmless() {
        let (_r, mut app) = busy_repo();
        draw(&mut app, 120, 30);
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Up(MouseButton::Middle),
            MouseEventKind::Drag(MouseButton::Left),
        ] {
            mouse(&mut app, kind, 500, 500, KeyModifiers::NONE);
            mouse(&mut app, kind, 0, 0, KeyModifiers::NONE);
        }
        wheel_anywhere(&mut app);
        assert_eq!(app.tab, Tab::Changes);
    }

    fn wheel_anywhere(app: &mut App) {
        for (x, y) in [(0, 0), (119, 29), (60, 15), (500, 500)] {
            mouse(app, MouseEventKind::ScrollDown, x, y, KeyModifiers::NONE);
            mouse(app, MouseEventKind::ScrollUp, x, y, KeyModifiers::NONE);
        }
    }

    // ------------------------------------------------------------ resizing panes

    use crate::panes::{Divider, Geom, permille};

    fn seam(app: &App, d: Divider) -> Geom {
        app.hits
            .divider(d)
            .unwrap_or_else(|| panic!("{d:?} is not on screen"))
    }

    fn down(app: &mut App, x: u16, y: u16) {
        mouse(
            app,
            MouseEventKind::Down(MouseButton::Left),
            x,
            y,
            KeyModifiers::NONE,
        );
    }

    fn drag(app: &mut App, x: u16, y: u16) {
        mouse(
            app,
            MouseEventKind::Drag(MouseButton::Left),
            x,
            y,
            KeyModifiers::NONE,
        );
    }

    fn up(app: &mut App, x: u16, y: u16) {
        mouse(
            app,
            MouseEventKind::Up(MouseButton::Left),
            x,
            y,
            KeyModifiers::NONE,
        );
    }

    /// Grab the seam of a side-by-side split, move the pointer one cell at a time to column
    /// `to` and let go.
    fn drag_seam(app: &mut App, d: Divider, to: u16, w: u16, h: u16) {
        let g = seam(app, d);
        let (x, y) = (g.origin + g.size, 8);
        down(app, x, y);
        let step: i32 = if to >= x { 1 } else { -1 };
        let mut at = x as i32;
        while at != to as i32 {
            at += step;
            drag(app, at as u16, y);
            draw(app, w, h);
        }
        up(app, to, y);
    }

    fn app_with_settings_file() -> (TestRepo, App, std::path::PathBuf, tempfile::TempDir) {
        let (r, _) = busy_repo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        let app = App::new_with(r.git.clone(), Settings::default(), Some(path.clone()));
        (r, app, path, dir)
    }

    #[test]
    fn dragging_the_border_resizes_the_left_pane_and_saves_it() {
        let (_r, mut app, path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        let before = seam(&app, Divider::Changes);
        assert_eq!((before.origin, before.total), (0, 120));

        drag_seam(
            &mut app,
            Divider::Changes,
            before.origin + before.size + 12,
            120,
            30,
        );
        let after = seam(&app, Divider::Changes);
        assert_eq!(
            after.size,
            before.size + 12,
            "the border followed the pointer"
        );
        assert!(app.resizing.is_none());
        let saved = Settings::load(&path);
        assert_eq!(
            saved.splits.get(Divider::Changes),
            Some(permille(after.size, 120)),
            "saved when the button went up"
        );

        // and back again, to the left
        drag_seam(&mut app, Divider::Changes, 30, 120, 30);
        assert_eq!(seam(&app, Divider::Changes).size, 30);
    }

    #[test]
    fn a_drag_keeps_both_panes_usable() {
        let (_r, mut app, _path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        drag_seam(&mut app, Divider::Changes, 119, 120, 30);
        assert_eq!(
            seam(&app, Divider::Changes).size,
            100,
            "the diff keeps 20 columns"
        );
        drag_seam(&mut app, Divider::Changes, 0, 120, 30);
        assert_eq!(
            seam(&app, Divider::Changes).size,
            14,
            "the list keeps 14 columns"
        );
    }

    #[test]
    fn the_border_does_not_jump_when_grabbed_on_its_left_column() {
        let (_r, mut app, _path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        let g = seam(&app, Divider::Changes);
        // the list's last column belongs to the seam too (here it is not a scrollbar row)
        let (x, y) = (g.origin + g.size - 1, 28);
        assert!(app.hits.divider_at(x, y).is_some());
        down(&mut app, x, y);
        drag(&mut app, x + 5, y);
        up(&mut app, x + 5, y);
        draw(&mut app, 120, 30);
        assert_eq!(seam(&app, Divider::Changes).size, g.size + 5);
    }

    #[test]
    fn the_border_lights_up_while_it_is_dragged() {
        let (_r, mut app, _path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        let g = seam(&app, Divider::Changes);
        let x = g.origin + g.size;
        let colour_at = |app: &mut App| {
            let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, app)).unwrap();
            let style = term.backend().buffer()[(x + 4, 8)].style();
            (
                style.fg,
                term.backend().buffer()[(x + 4, 8)].symbol().to_string(),
            )
        };
        assert_ne!(colour_at(&mut app).0, Some(crate::theme::ACCENT));
        down(&mut app, x, 8);
        drag(&mut app, x + 4, 8);
        let (fg, symbol) = colour_at(&mut app);
        assert_eq!(symbol, "│", "the seam moved under the pointer");
        assert_eq!(fg, Some(crate::theme::ACCENT));
        up(&mut app, x + 4, 8);
        assert_ne!(
            colour_at(&mut app).0,
            Some(crate::theme::ACCENT),
            "back to normal"
        );
    }

    #[test]
    fn a_scrollbar_on_the_seam_keeps_its_clicks() {
        let (_r, mut app, _path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        let bar = at(&app, Hit::Bar(Pane::ChangesList));
        assert!(
            app.hits.divider_at(bar.x, bar.y + 2).is_some(),
            "the bar sits on the seam"
        );
        down(&mut app, bar.x, bar.y + bar.height / 2);
        assert!(app.drag.is_some(), "the scrollbar was grabbed");
        assert!(app.resizing.is_none());
        up(&mut app, bar.x, bar.y + bar.height / 2);
        assert!(app.settings.splits.is_default());
    }

    #[test]
    fn a_double_click_on_the_border_restores_the_default() {
        let (_r, mut app, path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        let default = seam(&app, Divider::Changes).size;
        drag_seam(&mut app, Divider::Changes, default + 15, 120, 30);
        assert!(Settings::load(&path).splits.get(Divider::Changes).is_some());

        draw(&mut app, 120, 30);
        let g = seam(&app, Divider::Changes);
        let x = g.origin + g.size;
        down(&mut app, x, 8);
        up(&mut app, x, 8);
        down(&mut app, x, 8);
        up(&mut app, x, 8);
        draw(&mut app, 120, 30);
        assert_eq!(seam(&app, Divider::Changes).size, default);
        assert!(
            Settings::load(&path).splits.is_default(),
            "the reset is saved too"
        );
    }

    #[test]
    fn a_plain_click_on_the_border_changes_and_saves_nothing() {
        let (_r, mut app, path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        let g = seam(&app, Divider::Changes);
        let x = g.origin + g.size;
        down(&mut app, x, 8);
        up(&mut app, x, 8);
        assert!(app.settings.splits.is_default());
        assert!(!path.exists(), "no settings file was written");
    }

    #[test]
    fn an_open_popup_blocks_the_borders() {
        let (_r, mut app, _path, _dir) = app_with_settings_file();
        key(&mut app, '?');
        draw(&mut app, 120, 30);
        let g = seam(&app, Divider::Changes);
        down(&mut app, g.origin + g.size, 8);
        assert!(app.resizing.is_none());
    }

    #[test]
    fn every_side_by_side_tab_has_a_border_to_drag() {
        let (_r, mut app, _path, _dir) = app_with_settings_file();
        for (tab, d) in [
            (Tab::Changes, Divider::Changes),
            (Tab::History, Divider::History),
            (Tab::Branches, Divider::Branches),
            (Tab::Stashes, Divider::Stashes),
            (Tab::Settings, Divider::Settings),
        ] {
            app.set_tab(tab);
            draw(&mut app, 120, 30);
            let g = seam(&app, d);
            drag_seam(&mut app, d, g.origin + g.size + 7, 120, 30);
            assert_eq!(seam(&app, d).size, g.size + 7, "{tab:?}");
        }
    }

    #[test]
    fn a_saved_size_decides_the_layout() {
        let (r, _) = busy_repo();
        let mut settings = Settings::default();
        settings.splits.set(Divider::Changes, 700);
        let mut app = App::new_with(r.git.clone(), settings, None);
        let screen = draw(&mut app, 120, 30);
        assert_eq!(seam(&app, Divider::Changes).size, 84);
        let top: Vec<char> = screen.lines().nth(2).unwrap().chars().collect();
        assert_eq!(
            (top[83], top[84]),
            ('┐', '┌'),
            "the second pane starts at column 84"
        );
        // the same share on a narrower terminal: the panes scale with the window
        let screen = draw(&mut app, 100, 30);
        assert_eq!(seam(&app, Divider::Changes).size, 70);
        let top: Vec<char> = screen.lines().nth(2).unwrap().chars().collect();
        assert_eq!((top[69], top[70]), ('┐', '┌'));
    }

    #[test]
    fn the_keys_move_the_border_and_reset_it() {
        let (_r, mut app, path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        let start = seam(&app, Divider::Changes).size;
        key(&mut app, '>');
        draw(&mut app, 120, 30);
        assert_eq!(
            seam(&app, Divider::Changes).size,
            start + 3,
            "3% of 120 columns"
        );
        key(&mut app, '>');
        draw(&mut app, 120, 30);
        key(&mut app, '<');
        draw(&mut app, 120, 30);
        assert_eq!(seam(&app, Divider::Changes).size, start + 3);
        assert_eq!(
            Settings::load(&path).splits.get(Divider::Changes),
            Some(permille(start + 3, 120)),
            "every step is saved"
        );

        key(&mut app, '=');
        draw(&mut app, 120, 30);
        assert_eq!(seam(&app, Divider::Changes).size, start);
        assert_eq!(app.flash.as_ref().unwrap().text, "Pane sizes reset");
        key(&mut app, '=');
        assert!(
            app.flash
                .as_ref()
                .unwrap()
                .text
                .contains("already the default")
        );
    }

    #[test]
    fn the_keys_stop_at_the_limits() {
        let (_r, mut app, _path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        for _ in 0..60 {
            key(&mut app, '>');
            draw(&mut app, 120, 30);
        }
        assert_eq!(seam(&app, Divider::Changes).size, 100);
        for _ in 0..60 {
            key(&mut app, '<');
            draw(&mut app, 120, 30);
        }
        assert_eq!(seam(&app, Divider::Changes).size, 14);
    }

    #[test]
    fn rows_keys_explain_when_there_is_nothing_to_resize() {
        let (_r, mut app, _path, _dir) = app_with_settings_file();
        draw(&mut app, 120, 30);
        key(&mut app, ']');
        assert!(
            app.flash
                .as_ref()
                .unwrap()
                .text
                .contains("no stacked split")
        );
        assert!(app.settings.splits.is_default());
    }

    /// A commit that changes `n` files, shown in the History tab.
    fn history_app(n: usize) -> (TestRepo, App) {
        let r = TestRepo::new();
        r.commit_file("seed.txt", "x\n", "seed");
        for i in 0..n {
            r.write(&format!("src/file{i}.txt"), "line\n");
        }
        r.sh(&["add", "-A"]);
        r.sh(&["commit", "-q", "-m", "many files"]);
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::History);
        (r, app)
    }

    #[test]
    fn the_file_list_in_history_can_be_dragged_taller_and_shorter() {
        let (_r, mut app) = history_app(12);
        draw(&mut app, 140, 40);
        let before = seam(&app, Divider::HistoryFiles);
        let rect = app.hits.divider_rect(Divider::HistoryFiles).unwrap();
        assert_eq!(rect.height, 1);
        assert_eq!(
            rect.y,
            before.origin + before.size - 1,
            "the list's bottom border row"
        );

        let (x, y) = (rect.x + 5, rect.y);
        down(&mut app, x, y);
        for dy in 1..=4 {
            drag(&mut app, x, y + dy);
            draw(&mut app, 140, 40);
        }
        up(&mut app, x, y + 4);
        assert_eq!(seam(&app, Divider::HistoryFiles).size, before.size + 4);
        assert!(app.settings.splits.get(Divider::HistoryFiles).is_some());

        // all the way up stops at a border pair plus one row
        let rect = app.hits.divider_rect(Divider::HistoryFiles).unwrap();
        down(&mut app, rect.x + 5, rect.y);
        drag(&mut app, rect.x + 5, 0);
        up(&mut app, rect.x + 5, 0);
        draw(&mut app, 140, 40);
        assert_eq!(seam(&app, Divider::HistoryFiles).size, 3);
    }

    #[test]
    fn the_diff_in_history_always_keeps_some_rows() {
        let (_r, mut app) = history_app(12);
        draw(&mut app, 140, 40);
        let rect = app.hits.divider_rect(Divider::HistoryFiles).unwrap();
        down(&mut app, rect.x + 5, rect.y);
        drag(&mut app, rect.x + 5, 39);
        up(&mut app, rect.x + 5, 39);
        let screen = draw(&mut app, 140, 40);
        let g = seam(&app, Divider::HistoryFiles);
        assert!(g.size < g.max + 1);
        assert!(app.history.diff.height >= 2, "{screen}");
    }

    #[test]
    fn the_row_keys_resize_the_file_list_in_history() {
        let (_r, mut app) = history_app(12);
        draw(&mut app, 140, 40);
        let start = seam(&app, Divider::HistoryFiles);
        let step = (start.total as u32 * 30 / 1000).max(1) as u16;
        key(&mut app, ']');
        draw(&mut app, 140, 40);
        assert_eq!(seam(&app, Divider::HistoryFiles).size, start.size + step);
        key(&mut app, '[');
        draw(&mut app, 140, 40);
        assert_eq!(seam(&app, Divider::HistoryFiles).size, start.size);
        // the column keys move the other border of the same tab
        let cols = seam(&app, Divider::History).size;
        key(&mut app, '>');
        draw(&mut app, 140, 40);
        assert!(seam(&app, Divider::History).size > cols);
        // `=` resets both
        key(&mut app, ']');
        draw(&mut app, 140, 40);
        key(&mut app, '=');
        draw(&mut app, 140, 40);
        assert!(app.settings.splits.is_default());
    }

    #[test]
    fn a_zoomed_commit_has_no_side_by_side_border() {
        let (_r, mut app) = history_app(3);
        draw(&mut app, 140, 40);
        assert!(app.hits.divider(Divider::History).is_some());
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        draw(&mut app, 140, 40);
        assert!(app.history.zoom);
        assert!(app.hits.divider(Divider::History).is_none());
        assert!(
            app.hits.divider(Divider::HistoryFiles).is_some(),
            "the list/diff one remains"
        );
        key(&mut app, '<');
        assert!(
            app.flash
                .as_ref()
                .unwrap()
                .text
                .contains("no side-by-side split")
        );
    }
}
