use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph};

use crate::action::{Action, GitCmd};
use crate::app::App;
use crate::diffview::{self, DiffSlot, DiffView};
use crate::hits::Pane;
use crate::listview::{RowList, Scroll, render_rows};
use crate::panes::{self, Divider};
use crate::popup::{ConfirmPopup, InputPopup, Popup};
use crate::theme;
use crate::util::truncate;
use crate::views::{move_sel, pane_block, title};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Focus {
    #[default]
    List,
    Diff,
}

#[derive(Default)]
pub struct State {
    pub selected: usize,
    pub scroll: Scroll,
    pub diff: DiffView,
    pub loaded: Option<String>,
    pub focus: Focus,
}

pub fn on_stashes_changed(app: &mut App) {
    let n = app.stashes.len();
    let st = &mut app.stash_view;
    st.selected = st.selected.min(n.saturating_sub(1));
    st.loaded = None;
    if n == 0 {
        st.focus = Focus::List;
    }
}

pub fn sync(app: &mut App) {
    let st = &mut app.stash_view;
    let Some(s) = app.stashes.get(st.selected) else {
        st.diff
            .set_message("No stashes - press n to stash your working changes");
        st.loaded = None;
        return;
    };
    let key = format!("{}|{}", s.refname, s.message);
    if st.loaded.as_deref() == Some(key.as_str()) {
        return;
    }
    match app.git.stash_diff(&s.refname) {
        Ok(t) if t.trim().is_empty() => st.diff.set_message("This stash has no textual changes"),
        Ok(t) => st.diff.set_text(&t, false),
        Err(e) => st.diff.set_message(e.to_string()),
    }
    st.loaded = Some(key);
}

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let diff = &mut app.stash_view.diff;
    match key.code {
        KeyCode::PageDown => {
            diff.page(1);
            return true;
        }
        KeyCode::PageUp => {
            diff.page(-1);
            return true;
        }
        KeyCode::Char('d') if ctrl => {
            diff.half_page(1);
            return true;
        }
        KeyCode::Char('u') if ctrl => {
            diff.half_page(-1);
            return true;
        }
        _ if ctrl => return false,
        _ => {}
    }
    match app.stash_view.focus {
        Focus::Diff => diff_key(app, key),
        Focus::List => list_key(app, key),
    }
}

fn diff_key(app: &mut App, key: KeyEvent) -> bool {
    let diff = &mut app.stash_view.diff;
    match key.code {
        KeyCode::Esc | KeyCode::Char('h') | KeyCode::Tab | KeyCode::BackTab => {
            app.stash_view.focus = Focus::List
        }
        KeyCode::Char('j') | KeyCode::Down => diff.scroll_by(1),
        KeyCode::Char('k') | KeyCode::Up => diff.scroll_by(-1),
        KeyCode::Char('g') | KeyCode::Home => diff.top(),
        KeyCode::Char('G') | KeyCode::End => diff.bottom(),
        KeyCode::Left => diff.hscroll_by(-4),
        KeyCode::Right => diff.hscroll_by(4),
        KeyCode::Char('n') => diff.next_hunk(),
        KeyCode::Char('N') => diff.prev_hunk(),
        KeyCode::Char('e') => {
            let target = diff.edit_target();
            app.edit_hunk(target);
        }
        _ => return false,
    }
    true
}

fn list_key(app: &mut App, key: KeyEvent) -> bool {
    let len = app.stashes.len();
    let current = app.stashes.get(app.stash_view.selected).cloned();
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => move_sel(&mut app.stash_view.selected, len, 1),
        KeyCode::Char('k') | KeyCode::Up => move_sel(&mut app.stash_view.selected, len, -1),
        KeyCode::Char('g') | KeyCode::Home => app.stash_view.selected = 0,
        KeyCode::Char('G') | KeyCode::End => app.stash_view.selected = len.saturating_sub(1),
        KeyCode::Tab | KeyCode::Char('l') | KeyCode::Right => {
            if len > 0 {
                app.stash_view.focus = Focus::Diff;
            }
        }
        KeyCode::Char('n') => {
            if app.status.is_clean() {
                app.flash_info("Nothing to stash - the working tree is clean");
            } else {
                app.popup = Some(Popup::Input(
                    InputPopup::new(
                        "Stash changes",
                        "Optional message (untracked files are included)",
                        "",
                        |msg| {
                            let mut cmd = GitCmd::new(
                                "Stashed changes",
                                &["stash", "push", "--include-untracked"],
                            );
                            if !msg.is_empty() {
                                cmd = cmd.arg("-m").arg(msg);
                            }
                            Action::Git(cmd)
                        },
                    )
                    .allow_empty(),
                ));
            }
        }
        KeyCode::Char('a') => {
            if let Some(s) = current {
                app.exec(Action::Git(
                    GitCmd::new(format!("Applied {}", s.refname), &["stash", "apply"])
                        .arg(s.refname),
                ));
            }
        }
        KeyCode::Enter | KeyCode::Char('o') => {
            if let Some(s) = current {
                app.exec(Action::Git(
                    GitCmd::new(format!("Popped {}", s.refname), &["stash", "pop"]).arg(s.refname),
                ));
            }
        }
        KeyCode::Char('d') => {
            if let Some(s) = current {
                app.popup = Some(Popup::Confirm(
                    ConfirmPopup::new(
                        "Drop stash",
                        format!("Permanently delete {}?\n\n{}", s.refname, s.message),
                        Action::Git(
                            GitCmd::new(format!("Dropped {}", s.refname), &["stash", "drop"])
                                .arg(s.refname),
                        ),
                    )
                    .danger(),
                ));
            }
        }
        KeyCode::Char('B') => {
            if let Some(s) = current {
                let r = s.refname.clone();
                app.popup = Some(Popup::Input(InputPopup::new(
                    format!("Branch from {}", s.refname),
                    "New branch name (the stash is applied there and dropped)",
                    "",
                    move |name| {
                        Action::Git(
                            GitCmd::new(
                                format!("Created '{name}' from the stash"),
                                &["stash", "branch"],
                            )
                            .arg(name)
                            .arg(r.clone()),
                        )
                    },
                )));
            }
        }
        _ => return false,
    }
    true
}

// ------------------------------------------------------------------ drawing

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let default = (area.width * 38 / 100).clamp(30.min(area.width), 70);
    let saved = app.settings.splits.get(Divider::Stashes);
    let w = panes::columns(&mut app.hits, Divider::Stashes, area, saved, default);
    let [left, right] =
        Layout::horizontal([Constraint::Length(w), Constraint::Min(10)]).areas(area);

    let focused = app.stash_view.focus == Focus::List;
    let block = pane_block(
        title(format!("Stashes ({})", app.stashes.len()), focused),
        focused,
    );
    let inner = block.inner(left);
    f.render_widget(block, left);
    if app.stashes.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::styled("No stashes", Style::new().add_modifier(Modifier::BOLD)),
                Line::styled("Press n to shelve your working changes", theme::muted()),
            ])
            .alignment(Alignment::Center),
            inner,
        );
    } else {
        let spec = RowList {
            pane: Pane::StashList,
            outer: left,
            inner,
            total: app.stashes.len(),
            row_h: 2,
            selected: Some(app.stash_view.selected),
            highlight: theme::selected(),
        };
        let stashes = &app.stashes;
        render_rows(f, &mut app.hits, &spec, &mut app.stash_view.scroll, |i| {
            let s = &stashes[i];
            let msg = s
                .message
                .strip_prefix("On ")
                .map(|m| m.to_string())
                .unwrap_or_else(|| s.message.clone());
            let item = ListItem::new(vec![
                Line::from(vec![
                    Span::styled(format!(" {} ", s.refname), Style::new().fg(theme::WARN)),
                    Span::styled(s.date.clone(), theme::muted()),
                ]),
                Line::from(Span::raw(format!(
                    "   {}",
                    truncate(&msg, inner.width.saturating_sub(4) as usize)
                ))),
            ]);
            (item, Some(i))
        });
    }

    let focused = app.stash_view.focus == Focus::Diff;
    let ttl = match app.stashes.get(app.stash_view.selected) {
        Some(s) => {
            let (a, d) = app.stash_view.diff.diff.stats();
            Line::from(vec![
                Span::styled(format!(" {} ", s.refname), theme::bold()),
                Span::styled(format!("+{a} "), Style::new().fg(theme::OK)),
                Span::styled(format!("−{d} "), Style::new().fg(theme::ERR)),
                Span::styled("· a apply · Enter pop · d drop · B branch ", theme::muted()),
            ])
        }
        None => title("Diff", focused),
    };
    let opts = app.view_opts();
    let slot = DiffSlot {
        hits: &mut app.hits,
        pane: Pane::StashDiff,
    };
    diffview::render(f, slot, right, &mut app.stash_view.diff, ttl, focused, opts);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::TestRepo;

    fn press(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn setup() -> (TestRepo, App) {
        let r = TestRepo::new();
        r.commit_file("a.txt", "one\n", "init");
        r.write("a.txt", "two\n");
        r.write("u.txt", "untracked\n");
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::Stashes);
        (r, app)
    }

    #[test]
    fn e_in_a_stash_diff_opens_the_work_tree_copy_at_the_hunk() {
        let (_r, mut app) = setup();
        app.on_key(press('n'));
        for c in "wip".chars() {
            app.on_key(press(c));
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.stashes.len(), 1);
        assert!(app.status.is_clean());

        app.on_key(press('l'));
        assert_eq!(app.stash_view.focus, Focus::Diff);
        app.on_key(press('e'));
        match app.external.take() {
            Some(crate::app::External::Editor { path, line }) => {
                assert_eq!(path, app.git.root.join("a.txt"));
                assert_eq!(line, Some(1));
            }
            _ => panic!("no editor was requested"),
        }

        // the untracked file only exists inside the stash now
        app.on_key(press('n'));
        app.on_key(press('e'));
        assert!(app.external.is_none());
        let note = app
            .flash
            .as_ref()
            .map(|f| f.text.clone())
            .unwrap_or_default();
        assert!(note.contains("u.txt"), "{note}");
    }

    #[test]
    fn stash_apply_pop_drop_cycle() {
        let (r, mut app) = setup();
        app.on_key(press('n'));
        assert!(matches!(app.popup, Some(Popup::Input(_))));
        for c in "wip stuff".chars() {
            app.on_key(press(c));
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            app.status.is_clean(),
            "stash should include untracked files"
        );
        assert_eq!(app.stashes.len(), 1);
        assert!(app.stashes[0].message.contains("wip stuff"));
        assert!(!app.stash_view.diff.diff.is_empty());

        app.on_key(press('a'));
        assert_eq!(app.status.entries.len(), 2);
        assert_eq!(app.stashes.len(), 1, "apply keeps the stash");

        r.sh(&["reset", "--hard", "-q"]);
        r.sh(&["clean", "-fdq"]);
        app.refresh_all();
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)); // pop
        assert_eq!(app.stashes.len(), 0);
        assert_eq!(app.status.entries.len(), 2);
    }

    #[test]
    fn drop_needs_confirmation() {
        let (_r, mut app) = setup();
        app.exec(Action::Git(GitCmd::new("s", &["stash", "push", "-u"])));
        assert_eq!(app.stashes.len(), 1);
        app.on_key(press('d'));
        assert!(matches!(app.popup, Some(Popup::Confirm(_))));
        app.on_key(press('y'));
        assert_eq!(app.stashes.len(), 0);
    }
}
