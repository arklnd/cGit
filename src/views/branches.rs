use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph};

use crate::action::{Action, GitCmd, switch_cmd};
use crate::app::App;
use crate::git::{Branch, BranchKind};
use crate::hits::{Hit, Pane};
use crate::listview::{RowList, Scroll, render_rows};
use crate::panes::{self, Divider};
use crate::popup::{ConfirmPopup, InputPopup, MenuPopup, Popup};
use crate::theme;
use crate::util::{fuzzy_match, truncate, width};
use crate::views::{copy_commit_hash, copy_hash_chip, move_sel, pane_block, title};

#[derive(Default)]
pub struct Detail {
    pub key: String,
    pub first_title: String,
    pub first: Vec<String>,
    pub second_title: String,
    pub second: Vec<String>,
}

#[derive(Default)]
pub struct State {
    pub filter: String,
    /// Indices into `App::branches`, grouped local -> remote -> tags.
    pub items: Vec<usize>,
    pub selected: usize,
    pub scroll: Scroll,
    pub detail: Detail,
}

pub fn rebuild(app: &mut App) {
    let prev = selected_branch(app).map(|b| b.full.clone());
    let filter = app.branch_view.filter.clone();
    let mut items = Vec::new();
    for kind in [BranchKind::Local, BranchKind::Remote, BranchKind::Tag] {
        let mut group: Vec<(i32, usize)> = Vec::new();
        for (i, b) in app
            .branches
            .iter()
            .enumerate()
            .filter(|(_, b)| b.kind == kind)
        {
            if let Some((score, _)) = fuzzy_match(&filter, &b.name) {
                group.push((if filter.is_empty() { 0 } else { score }, i));
            }
        }
        if !filter.is_empty() {
            group.sort_by_key(|g| std::cmp::Reverse(g.0));
        }
        items.extend(group.into_iter().map(|(_, i)| i));
    }
    let st = &mut app.branch_view;
    st.items = items;
    if let Some(p) = prev
        && let Some(pos) = st.items.iter().position(|&i| app.branches[i].full == p)
    {
        st.selected = pos;
    }
    st.selected = st.selected.min(st.items.len().saturating_sub(1));
    st.detail.key.clear();
}

fn selected_branch(app: &App) -> Option<&Branch> {
    app.branch_view
        .items
        .get(app.branch_view.selected)
        .and_then(|&i| app.branches.get(i))
}

pub fn sync(app: &mut App) {
    let Some(b) = selected_branch(app).cloned() else {
        app.branch_view.detail = Detail::default();
        return;
    };
    let key = format!("{}@{}@{:?}", b.full, b.sha, app.status.branch.oid);
    if app.branch_view.detail.key == key {
        return;
    }
    let git = &app.git;
    let head = app
        .status
        .branch
        .head
        .clone()
        .unwrap_or_else(|| "HEAD".into());
    let mut d = Detail {
        key,
        ..Default::default()
    };
    if b.is_head {
        if let Some(up) = &b.upstream {
            d.first_title = format!("Not pushed yet (ahead of {up})");
            d.first = git.commits_between(&format!("{up}..HEAD"), 30);
            d.second_title = format!("Not pulled yet (behind {up})");
            d.second = git.commits_between(&format!("HEAD..{up}"), 30);
        } else {
            d.first_title = "No upstream configured - press P to publish this branch".into();
        }
    } else {
        d.first_title = format!("Only on '{}'", b.name);
        d.first = git.commits_between(&format!("HEAD..{}", b.name), 30);
        d.second_title = format!("Only on current branch '{head}'");
        d.second = git.commits_between(&format!("{}..HEAD", b.name), 30);
    }
    app.branch_view.detail = d;
}

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let len = app.branch_view.items.len();
    let b = selected_branch(app).cloned();
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => move_sel(&mut app.branch_view.selected, len, 1),
        KeyCode::Char('k') | KeyCode::Up => move_sel(&mut app.branch_view.selected, len, -1),
        KeyCode::Char('g') | KeyCode::Home => app.branch_view.selected = 0,
        KeyCode::Char('G') | KeyCode::End => app.branch_view.selected = len.saturating_sub(1),
        KeyCode::Esc if !app.branch_view.filter.is_empty() => {
            app.branch_view.filter.clear();
            rebuild(app);
        }
        KeyCode::Char('/') => {
            let initial = app.branch_view.filter.clone();
            app.popup = Some(Popup::Input(
                InputPopup::new(
                    "Filter branches",
                    "Fuzzy filter, empty to clear",
                    &initial,
                    Action::BranchFilter,
                )
                .allow_empty(),
            ));
        }
        KeyCode::Enter => {
            let Some(b) = b else { return true };
            if b.is_head {
                app.flash_info(format!("Already on '{}'", b.name));
            } else {
                let has_local = b.kind == BranchKind::Remote
                    && app
                        .branches
                        .iter()
                        .any(|o| o.kind == BranchKind::Local && o.name == b.local_name());
                app.exec(Action::Git(switch_cmd(&b, has_local)));
            }
        }
        KeyCode::Char('n') => {
            let Some(b) = b else { return true };
            let start = b.name.clone();
            app.popup = Some(Popup::Input(InputPopup::new(
                format!("New branch from '{}'", b.name),
                "Branch name (you will be switched to it)",
                "",
                move |name| {
                    Action::Git(
                        GitCmd::new(
                            format!("Created and switched to '{name}'"),
                            &["switch", "-c"],
                        )
                        .arg(name)
                        .arg(start.clone()),
                    )
                },
            )));
        }
        KeyCode::Char('d') => {
            let Some(b) = b else { return true };
            delete(app, &b);
        }
        KeyCode::Char('m') => {
            let Some(b) = b else { return true };
            let Some(current) = app.status.branch.head.clone() else {
                app.flash_err("HEAD is detached - switch to a branch to merge into");
                return true;
            };
            if b.is_head {
                app.flash_err("Cannot merge a branch into itself");
                return true;
            }
            let name = b.name.clone();
            let merge = |label: String, extra: &[&str]| {
                let mut c = GitCmd::new(label, &["merge"]);
                for e in extra {
                    c = c.arg(*e);
                }
                Action::Git(c.arg(name.clone()))
            };
            app.popup = Some(Popup::Menu(MenuPopup::new(
                format!("Merge '{}' into '{current}'", b.name),
                vec![
                    (
                        "Merge (fast-forward when possible)".into(),
                        merge(format!("Merged '{}'", b.name), &["--no-edit"]),
                    ),
                    (
                        "Merge commit (--no-ff)".into(),
                        merge(
                            format!("Merged '{}' with a merge commit", b.name),
                            &["--no-ff", "--no-edit"],
                        ),
                    ),
                    (
                        "Squash (stage all changes, you commit)".into(),
                        merge(
                            format!("Squashed '{}' - review and commit", b.name),
                            &["--squash"],
                        ),
                    ),
                ],
            )));
        }
        KeyCode::Char('R') => {
            let Some(b) = b else { return true };
            if b.is_head {
                app.flash_err("Cannot rebase a branch onto itself");
                return true;
            }
            let cur = app
                .status
                .branch
                .head
                .clone()
                .unwrap_or_else(|| "HEAD".into());
            app.popup = Some(Popup::Confirm(ConfirmPopup::new(
                "Rebase",
                format!(
                    "Rebase '{cur}' onto '{}'?\n\nYour commits are replayed on top of it. Conflicts can be resolved in the Conflicts tab.",
                    b.name
                ),
                Action::Git(
                    GitCmd::new(format!("Rebased '{cur}' onto '{}'", b.name), &["rebase"])
                        .arg(b.name.clone()),
                ),
            )));
        }
        KeyCode::Char('e') => {
            let Some(b) = b else { return true };
            if b.kind != BranchKind::Local {
                app.flash_err("Only local branches can be renamed");
                return true;
            }
            let old = b.name.clone();
            app.popup = Some(Popup::Input(InputPopup::new(
                format!("Rename '{}'", b.name),
                "New name",
                &b.name,
                move |new| {
                    Action::Git(
                        GitCmd::new(format!("Renamed to '{new}'"), &["branch", "-m"])
                            .arg(old.clone())
                            .arg(new),
                    )
                },
            )));
        }
        KeyCode::Char('y') => copy_hash(app),
        _ => return false,
    }
    true
}

/// Copy the full hash of the commit that the selected branch or tag points at (a click on the
/// hash or the chip in the details does the same). The short hash on screen is not enough to
/// paste anywhere that wants the real one, and an annotated tag is followed to its commit.
pub fn copy_hash(app: &mut App) {
    let Some(b) = selected_branch(app) else {
        return;
    };
    let rev = format!("{}^{{commit}}", b.full);
    match app.git.run(["rev-parse", "--verify", rev.as_str()]) {
        Ok(out) => copy_commit_hash(app, "commit ", out.trim()),
        Err(e) => app.flash_err(e),
    }
}

fn delete(app: &mut App, b: &Branch) {
    match b.kind {
        BranchKind::Local => {
            if b.is_head {
                app.flash_err("Cannot delete the branch you are on - switch first");
                return;
            }
            app.popup = Some(Popup::Confirm(ConfirmPopup::new(
                "Delete branch",
                format!("Delete local branch '{}'?", b.name),
                Action::Git(
                    GitCmd::new(format!("Deleted '{}'", b.name), &["branch", "-d"])
                        .arg(b.name.clone()),
                ),
            )));
        }
        BranchKind::Remote => {
            let Some((remote, name)) = b.remote_parts() else {
                return;
            };
            app.popup = Some(Popup::Confirm(
                ConfirmPopup::new(
                    "Delete remote branch",
                    format!("Delete '{name}' from the remote '{remote}'?\n\nThis affects everyone using that remote."),
                    Action::Git(
                        GitCmd::new(format!("Deleted '{}' on {remote}", name), &["push"])
                            .arg(remote.to_string())
                            .arg("--delete")
                            .arg(name.to_string())
                            .net(),
                    ),
                )
                .danger(),
            ));
        }
        BranchKind::Tag => {
            app.popup = Some(Popup::Confirm(ConfirmPopup::new(
                "Delete tag",
                format!("Delete the local tag '{}'?", b.name),
                Action::Git(
                    GitCmd::new(format!("Deleted tag '{}'", b.name), &["tag", "-d"])
                        .arg(b.name.clone()),
                ),
            )));
        }
    }
}

// ------------------------------------------------------------------ drawing

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let default = (area.width * 48 / 100).clamp(34.min(area.width), 90);
    let saved = app.settings.splits.get(Divider::Branches);
    let w = panes::columns(&mut app.hits, Divider::Branches, area, saved, default);
    let [left, right] =
        Layout::horizontal([Constraint::Length(w), Constraint::Min(10)]).areas(area);
    draw_list(app, f, left);
    draw_detail(app, f, right);
}

fn group_label(kind: BranchKind) -> (&'static str, Color) {
    match kind {
        BranchKind::Local => ("Local branches", Color::Green),
        BranchKind::Remote => ("Remote branches", Color::Magenta),
        BranchKind::Tag => ("Tags", Color::Yellow),
    }
}

fn draw_list(app: &mut App, f: &mut Frame, area: Rect) {
    let filter = app.branch_view.filter.clone();
    let mut block = pane_block(title("Branches", true), true);
    if !filter.is_empty() {
        block = block.title_top(
            Line::styled(format!(" / {filter} "), Style::new().fg(theme::WARN)).right_aligned(),
        );
    }
    block = block.title_bottom(Line::styled(
        format!(" {} shown ", app.branch_view.items.len()),
        theme::muted(),
    ));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if app.branch_view.items.is_empty() {
        f.render_widget(
            Paragraph::new("No branches match")
                .alignment(Alignment::Center)
                .style(theme::muted()),
            inner,
        );
        return;
    }

    let w = inner.width as usize;
    // group headers are display-only rows between the branches
    #[derive(Clone, Copy)]
    enum Row {
        Header(BranchKind, usize),
        Branch(usize),
    }
    let mut display: Vec<Row> = Vec::with_capacity(app.branch_view.items.len() + 3);
    let mut prev: Option<BranchKind> = None;
    for (pos, &bi) in app.branch_view.items.iter().enumerate() {
        let kind = app.branches[bi].kind;
        if prev != Some(kind) {
            prev = Some(kind);
            let n = app
                .branch_view
                .items
                .iter()
                .filter(|&&i| app.branches[i].kind == kind)
                .count();
            display.push(Row::Header(kind, n));
        }
        display.push(Row::Branch(pos));
    }
    let selected = display
        .iter()
        .position(|r| matches!(r, Row::Branch(p) if *p == app.branch_view.selected));
    let spec = RowList {
        pane: Pane::Branches,
        outer: area,
        inner,
        total: display.len(),
        row_h: 1,
        selected,
        highlight: theme::selected(),
    };
    let (items, branches) = (&app.branch_view.items, &app.branches);
    render_rows(
        f,
        &mut app.hits,
        &spec,
        &mut app.branch_view.scroll,
        |row| match display[row] {
            Row::Header(kind, n) => {
                let (label, color) = group_label(kind);
                let item = ListItem::new(Line::styled(
                    format!("▾ {label} ({n})"),
                    Style::new().fg(color).add_modifier(Modifier::BOLD),
                ));
                (item, None)
            }
            Row::Branch(pos) => (
                ListItem::new(branch_line(&branches[items[pos]], w)),
                Some(pos),
            ),
        },
    );
}

fn branch_line(b: &Branch, w: usize) -> Line<'static> {
    let color = match b.kind {
        BranchKind::Local => Color::Reset,
        BranchKind::Remote => Color::Magenta,
        BranchKind::Tag => Color::Yellow,
    };
    let mut right = String::new();
    if b.ahead > 0 {
        right.push_str(&format!("↑{} ", b.ahead));
    }
    if b.behind > 0 {
        right.push_str(&format!("↓{} ", b.behind));
    }
    if b.gone {
        right.push_str("gone ");
    }
    right.push_str(&b.rel_date);
    let right_w = width(&right);
    let name = truncate(&b.name, w.saturating_sub(right_w + 5));
    let pad = w.saturating_sub(3 + width(&name) + right_w + 1);
    let name_style = if b.is_head {
        Style::new().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(color)
    };
    Line::from(vec![
        Span::styled(
            if b.is_head { " ● " } else { "   " },
            Style::new().fg(Color::Green),
        ),
        Span::styled(name, name_style),
        Span::raw(" ".repeat(pad)),
        Span::styled(right, theme::muted()),
    ])
}

fn draw_detail(app: &mut App, f: &mut Frame, area: Rect) {
    let heading = title("Details", false);
    let heading_w = heading.width();
    let block = pane_block(heading, false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let Some(b) = selected_branch(app).cloned() else {
        return;
    };
    copy_hash_chip(f, &mut app.hits, area, heading_w);
    // the hash on the second line copies too
    let at = Rect::new(inner.x, inner.y + 1, width(&b.sha) as u16, 1);
    app.hits.add(at.intersection(inner), Hit::CopyHash);
    let d = &app.branch_view.detail;

    let mut lines: Vec<Line> = vec![
        Line::from(vec![
            Span::styled(b.name.clone(), theme::bold().fg(Color::Green)),
            if b.is_head {
                Span::styled("  (current)", theme::muted())
            } else {
                Span::raw("")
            },
        ]),
        Line::from(vec![
            Span::styled(format!("{} ", b.sha), Style::new().fg(Color::Yellow)),
            Span::raw(truncate(
                &b.subject,
                inner.width.saturating_sub(12) as usize,
            )),
        ]),
        Line::styled(format!("{} · {}", b.author, b.rel_date), theme::muted()),
    ];
    if let Some(up) = &b.upstream {
        lines.push(Line::from(vec![
            Span::styled("tracks ", theme::muted()),
            Span::styled(up.clone(), Style::new().fg(Color::Magenta)),
            Span::styled(
                if b.gone {
                    "  (gone on remote)".to_string()
                } else {
                    format!("  ↑{} ↓{}", b.ahead, b.behind)
                },
                theme::muted(),
            ),
        ]));
    }
    lines.push(Line::raw(""));
    let section =
        |title: &str, commits: &[String], color: Color, lines: &mut Vec<Line<'static>>| {
            if title.is_empty() {
                return;
            }
            lines.push(Line::styled(
                format!("{title} ({})", commits.len()),
                Style::new().fg(color).add_modifier(Modifier::BOLD),
            ));
            for c in commits.iter().take(10) {
                let (hash, subject) = c.split_once(' ').unwrap_or((c, ""));
                lines.push(Line::from(vec![
                    Span::styled(format!("  {hash} "), Style::new().fg(Color::Yellow)),
                    Span::raw(truncate(subject, inner.width.saturating_sub(12) as usize)),
                ]));
            }
            if commits.len() > 10 {
                lines.push(Line::styled(
                    format!("  … and {} more", commits.len() - 10),
                    theme::muted(),
                ));
            }
            lines.push(Line::raw(""));
        };
    section(&d.first_title, &d.first, Color::Green, &mut lines);
    section(&d.second_title, &d.second, Color::Red, &mut lines);

    f.render_widget(Paragraph::new(lines), inner);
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
        r.commit_file("a.txt", "1\n", "init");
        r.sh(&["branch", "feature"]);
        r.sh(&["branch", "bugfix"]);
        r.sh(&["tag", "v1"]);
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::Branches);
        (r, app)
    }

    #[test]
    fn groups_local_then_tags() {
        let (_r, app) = setup();
        let kinds: Vec<_> = app
            .branch_view
            .items
            .iter()
            .map(|&i| app.branches[i].kind)
            .collect();
        assert_eq!(kinds.first(), Some(&BranchKind::Local));
        assert_eq!(kinds.last(), Some(&BranchKind::Tag));
        assert_eq!(kinds.iter().filter(|k| **k == BranchKind::Local).count(), 3);
    }

    #[test]
    fn enter_switches_branch() {
        let (r, mut app) = setup();
        let pos = app
            .branch_view
            .items
            .iter()
            .position(|&i| app.branches[i].name == "feature")
            .unwrap();
        app.branch_view.selected = pos;
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.status.branch.head.as_deref(), Some("feature"));
        assert_eq!(
            r.git.run(["branch", "--show-current"]).unwrap().trim(),
            "feature"
        );
    }

    #[test]
    fn filter_narrows_list() {
        let (_r, mut app) = setup();
        app.exec(Action::BranchFilter("bug".into()));
        assert_eq!(app.branch_view.items.len(), 1);
        assert_eq!(app.branches[app.branch_view.items[0]].name, "bugfix");
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.branch_view.items.len() > 1);
    }

    #[test]
    fn y_copies_the_full_commit_hash_of_a_branch_or_a_tag() {
        let (r, mut app) = setup();
        r.sh(&["switch", "-q", "feature"]);
        r.commit_file("f.txt", "f\n", "feature work");
        r.sh(&["switch", "-q", "main"]);
        r.sh(&["tag", "-a", "v2", "-m", "an annotated tag", "feature"]);
        app.refresh_all();

        for name in ["feature", "main", "v1", "v2"] {
            let pos = app
                .branch_view
                .items
                .iter()
                .position(|&i| app.branches[i].name == name)
                .unwrap();
            app.branch_view.selected = pos;
            let want = r
                .git
                .run(["rev-parse", &format!("{name}^{{commit}}")])
                .unwrap();
            let want = want.trim();
            app.flash = None;
            crate::util::take_copied();
            app.on_key(press('y'));
            assert_eq!(
                crate::util::take_copied().as_deref(),
                Some(want),
                "{name}: the full hash of the commit, also for an annotated tag"
            );
            let f = app.flash.as_ref().unwrap_or_else(|| panic!("{name}"));
            assert_eq!(
                f.text,
                format!("Copied commit {want} (needs a terminal with OSC 52 support)"),
                "{name}: the message shows the whole hash"
            );
        }
    }

    #[test]
    fn y_without_branches_does_nothing() {
        let (_r, mut app) = setup();
        app.exec(Action::BranchFilter("no such branch".into()));
        assert!(app.branch_view.items.is_empty());
        app.flash = None;
        crate::util::take_copied();
        app.on_key(press('y'));
        assert!(app.flash.is_none());
        assert_eq!(crate::util::take_copied(), None);
    }

    #[test]
    fn delete_current_branch_is_refused() {
        let (_r, mut app) = setup();
        let pos = app
            .branch_view
            .items
            .iter()
            .position(|&i| app.branches[i].is_head)
            .unwrap();
        app.branch_view.selected = pos;
        app.on_key(press('d'));
        assert!(app.popup.is_none());
        assert!(app.flash.is_some());
    }

    #[test]
    fn delete_unmerged_branch_offers_force() {
        let (r, mut app) = setup();
        r.sh(&["switch", "-q", "feature"]);
        r.commit_file("f.txt", "f\n", "unmerged work");
        r.sh(&["switch", "-q", "main"]);
        app.refresh_all();
        let pos = app
            .branch_view
            .items
            .iter()
            .position(|&i| app.branches[i].name == "feature")
            .unwrap();
        app.branch_view.selected = pos;
        app.on_key(press('d'));
        assert!(matches!(app.popup, Some(Popup::Confirm(_))));
        app.on_key(press('y')); // `branch -d` fails -> force prompt
        assert!(
            matches!(app.popup, Some(Popup::Confirm(_))),
            "expected the force-delete confirmation"
        );
        app.on_key(press('y'));
        assert!(
            r.git
                .run(["branch", "--list", "feature"])
                .unwrap()
                .trim()
                .is_empty()
        );
    }

    #[test]
    fn merge_menu_merges_branch() {
        let (r, mut app) = setup();
        r.sh(&["switch", "-q", "feature"]);
        r.commit_file("f.txt", "f\n", "feature work");
        r.sh(&["switch", "-q", "main"]);
        app.refresh_all();
        let pos = app
            .branch_view
            .items
            .iter()
            .position(|&i| app.branches[i].name == "feature")
            .unwrap();
        app.branch_view.selected = pos;
        app.on_key(press('m'));
        app.on_key(press('1'));
        assert!(r.dir.path().join("f.txt").exists());
    }
}
