use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};

use std::time::Duration;

use crate::app::{App, BUSY_BOX_AFTER, FlashKind, Tab};
use crate::git::{BranchKind, RepoState};
use crate::hits::{Hit, Pane};
use crate::theme;
use crate::util::{truncate, width};
use crate::views;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// A frame of the spinner, driven by the clock so it turns smoothly whatever the redraw rate.
fn spinner(elapsed: Duration) -> &'static str {
    SPINNER[(elapsed.as_millis() / 80) as usize % SPINNER.len()]
}

fn seconds(elapsed: Duration) -> String {
    format!("{:.1}s", elapsed.as_secs_f32())
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    app.hits.clear();
    let [header, tabs, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(f, app, header);
    draw_tabs(f, app, tabs);
    match app.tab {
        Tab::Changes => views::changes::draw(app, f, body),
        Tab::History => views::history::draw(app, f, body),
        Tab::Branches => views::branches::draw(app, f, body),
        Tab::Stashes => views::stashes::draw(app, f, body),
        Tab::Conflicts => views::conflicts::draw(app, f, body),
        Tab::Settings => views::settings::draw(app, f, body),
        Tab::Github => views::github::draw(app, f, body),
    }
    draw_status(f, app, status);
    // the seam being dragged lights up so it is clear what moves
    if let Some(r) = app.resizing
        && let Some(seam) = app.hits.divider_rect(r.d)
    {
        f.buffer_mut().set_style(
            seam,
            Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
        );
    }

    if let Some(p) = app.popup.as_mut() {
        app.hits.begin_modal();
        app.hits.add(area, Hit::Backdrop);
        p.render(f, area, &mut app.hits);
    }
    draw_busy_box(f, app, area);
}

/// A box in the middle of the screen while a local operation runs for a noticeable time, so it
/// is clear that cGit has not frozen and why input is paused.
fn draw_busy_box(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(task) = app.task.as_ref().filter(|t| t.blocking) else {
        return;
    };
    let elapsed = task.started.elapsed();
    if elapsed < BUSY_BOX_AFTER {
        return;
    }
    let w = area.width.min(64);
    let inner_w = w.saturating_sub(6).max(10) as usize;
    let hint_lines = if task.hint.is_empty() {
        0
    } else {
        width(task.hint).div_ceil(inner_w).max(1)
    };
    let h = (7 + hint_lines as u16).min(area.height);
    let popup = area.centered(Constraint::Length(w), Constraint::Length(h));
    app.hits.begin_modal();
    app.hits.add(area, Hit::Area(Pane::Dialog));

    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .title(Line::styled(
            " Working ",
            Style::new().fg(theme::WARN).add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::new().fg(theme::WARN));
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let lines = vec![
        Line::raw(""),
        Line::from(vec![
            Span::styled(
                format!("  {}  ", spinner(elapsed)),
                Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(task.label.clone(), theme::bold()),
        ]),
        Line::styled(format!("      {}", seconds(elapsed)), theme::muted()),
    ];
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }),
        Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), 3),
    );
    if !task.hint.is_empty() {
        f.render_widget(
            Paragraph::new(Line::styled(task.hint, theme::muted())).wrap(Wrap { trim: false }),
            Rect::new(
                inner.x + 4,
                inner.y + 4,
                inner.width.saturating_sub(6),
                inner.height.saturating_sub(5),
            ),
        );
    }
    f.render_widget(
        Paragraph::new(Line::styled(
            "input is paused until git is done · Ctrl+C quits",
            theme::muted(),
        ))
        .alignment(Alignment::Center),
        Rect::new(
            inner.x,
            inner.y + inner.height.saturating_sub(1),
            inner.width,
            1,
        ),
    );
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let b = &app.status.branch;
    let mut spans = vec![
        Span::styled(
            " cGit ",
            Style::new()
                .fg(Color::Black)
                .bg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {} ", app.git.name()), theme::bold()),
        Span::styled("│ ", theme::muted()),
    ];
    match &b.head {
        Some(h) => spans.push(Span::styled(
            format!("⎇ {h}"),
            Style::new().fg(theme::OK).add_modifier(Modifier::BOLD),
        )),
        None => {
            let short = b
                .oid
                .as_deref()
                .map(|o| &o[..o.len().min(7)])
                .unwrap_or("?");
            spans.push(Span::styled(
                format!("HEAD detached at {short}"),
                Style::new().fg(theme::WARN).add_modifier(Modifier::BOLD),
            ));
        }
    }
    if let Some(up) = &b.upstream {
        spans.push(Span::styled(format!(" → {up}"), theme::muted()));
        if b.ahead > 0 {
            spans.push(Span::styled(
                format!(" ↑{}", b.ahead),
                Style::new().fg(theme::WARN),
            ));
        }
        if b.behind > 0 {
            spans.push(Span::styled(
                format!(" ↓{}", b.behind),
                Style::new().fg(theme::ERR),
            ));
        }
    }
    if let Some(label) = app.repo_state.label() {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            format!(" {label} "),
            Style::new()
                .fg(Color::White)
                .bg(theme::ERR)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let left = Line::from(spans);
    let left_width = left.width();
    f.render_widget(Paragraph::new(left), area);

    if let Some(task) = &app.task {
        let elapsed = task.started.elapsed();
        let text = format!("{} {} {} ", spinner(elapsed), task.label, seconds(elapsed));
        f.render_widget(
            Paragraph::new(Span::styled(text, Style::new().fg(theme::WARN)))
                .alignment(Alignment::Right),
            area,
        );
    } else if app.settings.update_check
        && let Some(release) = &app.update.available
    {
        // a reminder that stays until cGit is updated, if there is room for it
        let chip = format!(" ↑ {} ", release.version);
        if left_width + width(&chip) + 2 <= area.width as usize {
            f.render_widget(
                Paragraph::new(Span::styled(
                    chip,
                    Style::new()
                        .fg(Color::Black)
                        .bg(theme::WARN)
                        .add_modifier(Modifier::BOLD),
                ))
                .alignment(Alignment::Right),
                area,
            );
        }
    }
}

fn draw_tabs(f: &mut Frame, app: &mut App, area: Rect) {
    let mut spans: Vec<Span> = vec![Span::raw(" ")];
    let mut x = area.x + 1;
    let shown = app.tabs();
    for (i, tab) in shown.iter().enumerate() {
        let count = match tab {
            Tab::Changes => app
                .status
                .entries
                .iter()
                .filter(|e| !e.is_conflict())
                .count(),
            Tab::Stashes => app.stashes.len(),
            Tab::Conflicts => app.status.conflict_count(),
            Tab::Branches => app
                .branches
                .iter()
                .filter(|b| b.kind == BranchKind::Local)
                .count(),
            Tab::Github => views::github::open_prs(app),
            Tab::History | Tab::Settings => 0,
        };
        let suffix = if count > 0 {
            let plus = if *tab == Tab::Github && views::github::open_prs_capped(app) {
                "+"
            } else {
                ""
            };
            format!(" ({count}{plus})")
        } else {
            String::new()
        };
        let label = format!(" {} {}{} ", i + 1, tab.title(), suffix);
        let hot = *tab == Tab::Conflicts && count > 0;
        let style = if *tab == app.tab {
            Style::new()
                .fg(Color::Black)
                .bg(if hot { theme::ERR } else { theme::ACCENT })
                .add_modifier(Modifier::BOLD)
        } else if hot {
            Style::new().fg(theme::ERR).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Gray)
        };
        app.hits.add(
            Rect::new(x, area.y, width(&label) as u16, 1),
            Hit::Tab(*tab),
        );
        x += width(&label) as u16 + 1;
        spans.push(Span::styled(label, style));
        spans.push(Span::raw(" "));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    if app.repo_state == RepoState::Clean && app.status.is_clean() {
        f.render_widget(
            Paragraph::new(Span::styled("working tree clean ", theme::muted()))
                .alignment(Alignment::Right),
            area,
        );
    }
}

fn hints(app: &App) -> Vec<(&'static str, &'static str)> {
    use views::{changes, conflicts, history, stashes};
    let mut h: Vec<(&str, &str)> = match app.tab {
        Tab::Changes => match app.changes.focus {
            changes::Focus::List => vec![
                ("Space", "stage"),
                ("a", "stage all"),
                ("u", "unstage all"),
                ("c", "commit"),
                ("Enter", "diff"),
                ("d", "discard"),
                ("s", "stash"),
            ],
            changes::Focus::Diff => vec![
                ("j/k", "scroll"),
                ("←/→", "sideways"),
                ("n/N", "hunk"),
                ("Space", "stage hunk"),
                ("a/u", "whole file"),
                ("d", "discard hunk"),
                ("e", "edit"),
                ("Esc", "back"),
            ],
        },
        Tab::History => match app.history.focus {
            history::Focus::Graph => vec![
                ("j/k", "move"),
                ("Tab", "details"),
                ("Enter", "zoom"),
                ("/", "search"),
                ("a", "scope"),
                ("c", "checkout"),
                ("C", "pick"),
                ("R", "reset"),
                ("y", "copy hash"),
                ("Y", "copy parent"),
            ],
            history::Focus::Files => vec![
                ("j/k", "file"),
                ("Tab", "diff"),
                ("y", "copy hash"),
                ("Y", "copy parent"),
                ("Esc", "back"),
            ],
            history::Focus::Diff => vec![
                ("j/k", "scroll"),
                ("←/→", "sideways"),
                ("n/N", "hunk"),
                ("e", "edit"),
                ("y", "copy hash"),
                ("Y", "copy parent"),
                ("Esc", "back"),
            ],
        },
        Tab::Branches => vec![
            ("Enter", "switch"),
            ("n", "new"),
            ("d", "delete"),
            ("m", "merge"),
            ("R", "rebase"),
            ("e", "rename"),
            ("y", "copy hash"),
            ("/", "filter"),
        ],
        Tab::Stashes => match app.stash_view.focus {
            stashes::Focus::List => vec![
                ("n", "new"),
                ("a", "apply"),
                ("Enter", "pop"),
                ("d", "drop"),
                ("B", "branch"),
            ],
            stashes::Focus::Diff => vec![
                ("j/k", "scroll"),
                ("←/→", "sideways"),
                ("n/N", "hunk"),
                ("e", "edit"),
                ("Esc", "back"),
            ],
        },
        Tab::Github => {
            use views::github::{Section, issues, pulls, runs};
            let mut h = match app.github.section {
                Section::Pulls => match app.github.pulls.focus {
                    pulls::Focus::List => vec![
                        ("c", "checkout"),
                        ("n", "new"),
                        ("m", "merge"),
                        ("v", "review"),
                        ("C", "comment"),
                        ("d", "diff"),
                        ("s/a", "filter"),
                        ("o", "browser"),
                    ],
                    pulls::Focus::Detail => {
                        let mut keys =
                            vec![("j/k", "scroll"), ("Tab", "diff/overview"), ("n/N", "hunk")];
                        if app.github.pulls.show_diff {
                            keys.push(("e", "open file"));
                        }
                        keys.extend([("c", "checkout"), ("m", "merge"), ("Esc", "back")]);
                        keys
                    }
                },
                Section::Issues => match app.github.issues.focus {
                    issues::Focus::List => vec![
                        ("n", "new"),
                        ("C", "comment"),
                        ("x", "close/reopen"),
                        ("B", "branch"),
                        ("e", "edit"),
                        ("s/a", "filter"),
                        ("o", "browser"),
                    ],
                    issues::Focus::Detail => vec![("j/k", "scroll"), ("Esc", "back")],
                },
                Section::Runs => match app.github.runs.focus {
                    runs::Focus::List => vec![
                        ("v", "log"),
                        ("R", "re-run"),
                        ("F", "re-run failed"),
                        ("X", "cancel"),
                        ("W", "workflow"),
                        ("s/a", "filter"),
                        ("o", "browser"),
                    ],
                    runs::Focus::Detail => {
                        vec![
                            ("j/k", "scroll"),
                            ("G", "end"),
                            ("v", "log"),
                            ("Esc", "back"),
                        ]
                    }
                },
            };
            h.insert(0, (",/.", "section"));
            h.insert(1, ("Ctrl+R", "refresh"));
            h
        }
        Tab::Settings => vec![
            ("Enter", "edit/toggle"),
            ("h/l", "change"),
            ("a", "add remote"),
            ("e", "edit"),
            ("R", "rename"),
            ("d", "remove"),
            ("w", "layout"),
            ("z", "fold"),
        ],
        Tab::Conflicts => match app.conflicts.focus {
            conflicts::Focus::List => vec![
                ("Enter", "open"),
                ("O/T", "take side"),
                ("C", "continue"),
                ("A", "abort"),
                ("S", "skip"),
            ],
            conflicts::Focus::Doc => vec![
                ("j/k", "conflict"),
                ("o/t/b/x", "resolve"),
                ("s", "save"),
                ("e", "edit"),
                ("Esc", "back"),
            ],
        },
    };
    let doc_focus = app.tab == Tab::Conflicts && app.conflicts.focus == conflicts::Focus::Doc;
    if !doc_focus {
        h.push(("b", "branches"));
    }
    h.extend([("f/p/P", "sync"), ("?", "help"), ("w/z", "diff view")]);
    h
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    if let Some(task) = &app.task {
        let elapsed = task.started.elapsed();
        let note = if task.blocking {
            "input is paused until it finishes"
        } else {
            "you can keep browsing"
        };
        let text = truncate(
            &format!("{}  {}  ·  {note}", task.label, seconds(elapsed)),
            area.width.saturating_sub(4) as usize,
        );
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" {} ", spinner(elapsed)),
                    Style::new().fg(theme::WARN).add_modifier(Modifier::BOLD),
                ),
                Span::styled(text, Style::new().fg(theme::WARN)),
            ])),
            area,
        );
        return;
    }
    if let Some(flash) = &app.flash {
        let (icon, color) = match flash.kind {
            FlashKind::Ok => ("✔", theme::OK),
            FlashKind::Error => ("✗", theme::ERR),
            FlashKind::Info => ("●", theme::ACCENT),
        };
        let text = truncate(&flash.text, area.width.saturating_sub(4) as usize);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" {icon} "),
                    Style::new().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(text, Style::new().fg(color)),
            ])),
            area,
        );
        return;
    }

    let mut spans: Vec<Span> = vec![Span::raw(" ")];
    let mut used = 1;
    for (k, d) in hints(app) {
        let w = width(k) + width(d) + 3;
        if used + w > area.width as usize {
            break;
        }
        used += w;
        spans.push(Span::styled(k.to_string(), Style::new().fg(theme::ACCENT)));
        spans.push(Span::styled(format!(" {d}  "), theme::muted()));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::TestRepo;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    pub fn render(app: &mut App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buf.area.height {
            let mut line = String::new();
            for x in 0..buf.area.width {
                line.push_str(buf[(x, y)].symbol());
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    fn demo_repo() -> TestRepo {
        let r = TestRepo::new();
        r.commit_file("src/main.rs", "fn main() {}\n", "Initial commit");
        r.sh(&["switch", "-q", "-c", "feature/login"]);
        r.commit_file("src/login.rs", "pub fn login() {}\n", "Add login module");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("README.md", "# demo\n", "Add readme");
        r.sh(&["merge", "-q", "--no-ff", "--no-edit", "feature/login"]);
        r.sh(&["tag", "v0.1"]);
        r.write("src/main.rs", "fn main() {\n    println!(\"hi\");\n}\n");
        r.write("notes.txt", "todo\n");
        r
    }

    #[test]
    fn every_tab_renders_without_panicking() {
        let r = demo_repo();
        let mut app = App::new(r.git.clone());
        for (i, tab) in Tab::ALL.iter().enumerate() {
            app.set_tab(*tab);
            let screen = render(&mut app, 120, 34);
            assert!(screen.contains("cGit"), "tab {i}");
            assert!(screen.contains(tab.title()));
        }
    }

    #[test]
    fn the_header_reminds_of_a_newer_version_until_it_is_installed() {
        use crate::update::{CheckResult, Entry, releases_from_entries};
        let r = demo_repo();
        let mut app = App::new(r.git.clone());
        let chip = "↑ 99.0.0";
        assert!(!render(&mut app, 120, 20).contains(chip));

        let newer = releases_from_entries(&[Entry {
            tag_name: "v99.0.0".to_string(),
            prerelease: false,
            draft: false,
            published_at: Some("2090-01-01T00:00:00Z".to_string()),
        }]);
        app.on_update_check(
            CheckResult {
                releases: Ok(newer),
                checked_at: Some(0),
            },
            false,
        );
        let screen = render(&mut app, 120, 20);
        let header = screen.lines().next().unwrap();
        assert!(header.contains(chip), "{header}");
        assert!(
            header.contains("⎇ main"),
            "the branch is still there: {header}"
        );

        // no room: the chip gives way instead of covering the branch
        let narrow = render(&mut app, 24, 20);
        assert!(!narrow.lines().next().unwrap().contains(chip));

        // a person who turned the check off does not want to be reminded
        let mut s = app.settings.clone();
        s.update_check = false;
        app.update_settings(s);
        assert!(!render(&mut app, 120, 20).contains(chip));
    }

    #[test]
    fn changes_screen_shows_files_and_diff() {
        let r = demo_repo();
        let mut app = App::new(r.git.clone());
        let screen = render(&mut app, 120, 30);
        println!("{screen}");
        assert!(screen.contains("main.rs"));
        assert!(screen.contains("notes.txt"));
        assert!(screen.contains("println!"));
        assert!(screen.contains("⎇ main"));
    }

    #[test]
    fn history_screen_shows_tree_and_badges() {
        let r = demo_repo();
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::History);
        let screen = render(&mut app, 140, 36);
        println!("{screen}");
        assert!(screen.contains("Add login module"));
        assert!(screen.contains("●") || screen.contains("◉") || screen.contains("◆"));
        assert!(screen.contains("v0.1"));
        assert!(screen.contains("Files changed"));
    }

    #[test]
    fn switcher_popup_renders() {
        let r = demo_repo();
        let mut app = App::new(r.git.clone());
        app.on_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('b'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        let screen = render(&mut app, 120, 34);
        println!("{screen}");
        assert!(screen.contains("Switch branch"));
        assert!(screen.contains("feature/login"));
    }

    #[test]
    fn tiny_terminal_does_not_panic() {
        let r = demo_repo();
        let mut app = App::new(r.git.clone());
        for tab in Tab::ALL {
            app.set_tab(tab);
            for (w, h) in [(20, 6), (1, 1), (40, 10), (80, 12)] {
                render(&mut app, w, h);
            }
        }
        app.on_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('?'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        render(&mut app, 30, 8);
    }
}

#[cfg(test)]
mod screens {
    use super::tests::render;
    use super::*;
    use crate::git::testutil::TestRepo;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(app: &mut App, c: char) {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }

    #[test]
    #[ignore = "prints screens for eyeballing: cargo test screens -- --ignored --nocapture"]
    fn dump_screens() {
        let r = TestRepo::new();
        r.commit_file(
            "a.txt",
            "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n",
            "init",
        );
        r.sh(&["switch", "-q", "-c", "feat"]);
        r.commit_file(
            "a.txt",
            "one\nTWO-feat\nthree\nfour\nfive\nsix\nseven\nEIGHT-feat\n",
            "feat",
        );
        r.sh(&["switch", "-q", "main"]);
        r.commit_file(
            "a.txt",
            "one\nTWO-main\nthree\nfour\nfive\nsix\nseven\nEIGHT-main\n",
            "main",
        );
        r.write("wip.txt", "wip\n");
        r.sh(&["stash", "push", "-u", "-m", "half done"]);
        let mut app = App::new(r.git.clone());

        for (name, tab) in [("BRANCHES", Tab::Branches), ("STASHES", Tab::Stashes)] {
            app.set_tab(tab);
            println!("===== {name}\n{}", render(&mut app, 120, 24));
        }
        app.set_tab(Tab::Changes);
        key(&mut app, 'b');
        key(&mut app, 'f');
        println!("===== SWITCHER\n{}", render(&mut app, 120, 24));
        app.popup = None;

        app.exec(crate::action::Action::Git(crate::action::GitCmd::new(
            "m",
            &["merge", "--no-edit", "feat"],
        )));
        println!("===== CONFLICTS (list)\n{}", render(&mut app, 120, 24));
        key(&mut app, 'l');
        key(&mut app, 'o');
        println!(
            "===== CONFLICTS (doc, first resolved)\n{}",
            render(&mut app, 120, 24)
        );
        app.popup = Some(crate::popup::Popup::Help(crate::popup::HelpPopup {
            scroll: 0,
        }));
        println!("===== HELP\n{}", render(&mut app, 120, 24));
    }
}

#[cfg(test)]
mod settings_screens {
    use super::tests::render;
    use super::*;
    use crate::git::testutil::TestRepo;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    #[ignore = "prints screens for eyeballing: cargo test settings_screens -- --ignored --nocapture"]
    fn dump_settings_screens() {
        let r = TestRepo::new();
        r.sh(&["remote", "add", "origin", "git@github.com:team/cgit.git"]);
        r.sh(&[
            "remote",
            "add",
            "upstream",
            "https://github.com/someone/cgit.git",
        ]);
        r.git
            .run(["config", "--global", "user.name", "Global Person"])
            .unwrap();
        r.commit_file("src/lib.rs", "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\nfn main() {\n    println!(\"hi\");\n}\n", "init");
        r.write("src/lib.rs", "fn add(a: i64, b: i64) -> i64 {\n    a.checked_add(b).unwrap()\n}\n\nfn main() {\n    println!(\"hi\");\n    println!(\"bye\");\n}\n");
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::Settings);
        println!("===== SETTINGS\n{}", render(&mut app, 130, 28));
        app.set_tab(Tab::Changes);
        app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        println!("===== SIDE BY SIDE\n{}", render(&mut app, 130, 18));
    }
}

#[cfg(test)]
mod fold_screens {
    use super::tests::render;
    use super::*;
    use crate::git::testutil::TestRepo;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    #[ignore = "prints screens for eyeballing: cargo test fold_screens -- --ignored --nocapture"]
    fn dump_fold_screens() {
        let r = TestRepo::new();
        let base: Vec<String> = (1..=40)
            .map(|i| format!("    let step_{i} = run({i});"))
            .collect();
        r.commit_file("src/job.rs", &(base.join("\n") + "\n"), "init");
        let mut edited = base.clone();
        edited[5] = "    let step_6 = run_checked(6);".into();
        edited[30] = "    let step_31 = run_checked(31);".into();
        r.write("src/job.rs", &(edited.join("\n") + "\n"));
        let mut app = App::new(r.git.clone());
        println!("===== FOLDED (default)\n{}", render(&mut app, 110, 22));
        app.on_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
        println!("===== FULL FILE\n{}", render(&mut app, 110, 22));
        app.on_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        println!(
            "===== FULL FILE, 2nd change block selected with n\n{}",
            render(&mut app, 110, 22)
        );
    }
}

#[cfg(test)]
mod scroll_screens {
    use super::tests::render;
    use super::*;
    use crate::git::testutil::TestRepo;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    #[ignore = "prints screens for eyeballing: cargo test scroll_screens -- --ignored --nocapture"]
    fn dump_scroll_screens() {
        let r = TestRepo::new();
        for i in 0..40 {
            r.commit_file(
                &format!("src/file{i}.rs"),
                &format!("fn f{i}() {{}}\n"),
                &format!("Commit number {i}"),
            );
        }
        for i in 0..30 {
            r.write(&format!("work/changed{i:02}.txt"), "x\n");
        }
        r.write("src/file3.rs", "fn f3() {\n    println!(\"edited\");\n}\n");
        for b in 0..25 {
            r.sh(&["branch", &format!("feature/topic-{b:02}")]);
        }
        let mut app = App::new(r.git.clone());
        println!(
            "===== CHANGES (30 untracked + 1 modified, scrollbars + chips)\n{}",
            render(&mut app, 110, 18)
        );
        app.set_tab(Tab::History);
        for _ in 0..6 {
            app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        }
        println!("===== HISTORY (40 commits)\n{}", render(&mut app, 120, 20));
        app.set_tab(Tab::Branches);
        println!("===== BRANCHES (26)\n{}", render(&mut app, 110, 14));
        app.on_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        println!(
            "===== SWITCHER (26 branches)\n{}",
            render(&mut app, 110, 18)
        );
    }
}

#[cfg(test)]
mod busy_screens {
    use super::tests::render;
    use super::*;
    use crate::action::{Action, GitCmd};
    use crate::git::testutil::TestRepo;
    use std::time::Instant;

    #[test]
    #[ignore = "prints screens for eyeballing: cargo test busy_screens -- --ignored --nocapture"]
    fn dump_busy_screens() {
        let r = TestRepo::new();
        r.commit_file("src/main.rs", "fn main() {}\n", "init");
        r.sh(&["branch", "feature/login"]);
        let hook = r.dir.path().join(".git/hooks/post-checkout");
        std::fs::write(&hook, "#!/bin/sh\nsleep 2\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.exec(Action::Git(
            GitCmd::new("Switched to 'feature/login'", &["switch"]).arg("feature/login"),
        ));
        println!(
            "===== first moments (header + status bar only)\n{}",
            render(&mut app, 100, 14)
        );
        app.task.as_mut().unwrap().started =
            Instant::now() - std::time::Duration::from_millis(1700);
        println!(
            "===== after a moment (busy box)\n{}",
            render(&mut app, 100, 14)
        );
    }
}

#[cfg(test)]
mod graph_screens {
    use super::tests::render;
    use super::*;
    use crate::git::testutil::TestRepo;

    #[test]
    #[ignore = "prints screens for eyeballing: cargo test dump_history_graph -- --ignored --nocapture"]
    fn dump_history_graph() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "0\n", "initial commit");
        r.commit_file("a.txt", "1\n", "second on main");
        r.sh(&["switch", "-q", "-c", "feature/login"]);
        r.commit_file("login.rs", "1\n", "add login form");
        r.sh(&["switch", "-q", "main"]);
        r.sh(&["switch", "-q", "-c", "feature/search"]);
        r.commit_file("search.rs", "1\n", "add search box");
        r.commit_file("search.rs", "2\n", "debounce search");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("a.txt", "2\n", "fix typo on main");
        r.sh(&["merge", "-q", "--no-ff", "--no-edit", "feature/login"]);
        r.sh(&["switch", "-q", "-c", "hotfix"]);
        r.commit_file("hot.rs", "1\n", "urgent hotfix");
        r.sh(&["switch", "-q", "feature/search"]);
        r.commit_file("search.rs", "3\n", "highlight matches");
        r.sh(&["switch", "-q", "main"]);
        r.sh(&["merge", "-q", "--no-ff", "--no-edit", "hotfix"]);
        r.sh(&["merge", "-q", "--no-ff", "--no-edit", "feature/search"]);
        r.commit_file("a.txt", "3\n", "release notes");
        r.sh(&["tag", "v1.0"]);
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::History);
        println!("{}", render(&mut app, 100, 22));
    }
}
