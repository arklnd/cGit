use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};

use crate::action::{Action, GitCmd};
use crate::app::App;
use crate::diffview::{self, DiffView, ViewOpts};
use crate::git::log::LogScope;
use crate::git::{Commit, CommitFile, LogRow, RefKind, RefLabel};
use crate::popup::{ConfirmPopup, InputPopup, MenuPopup, Popup};
use crate::theme;
use crate::util::{base64, truncate, width};
use crate::views::{move_sel, pane_block, title};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Focus {
    #[default]
    Graph,
    Files,
    Diff,
}

pub struct Detail {
    pub hash: String,
    pub parents: Vec<String>,
    pub body: String,
    pub files: Vec<CommitFile>,
}

#[derive(Default)]
pub struct State {
    pub rows: Vec<LogRow>,
    /// Row index of every commit (graph-only rows are skipped).
    pub commits: Vec<usize>,
    pub selected: usize,
    pub list: ListState,
    pub scope: LogScope,
    pub limit: usize,
    pub exhausted: bool,
    pub detail: Option<Detail>,
    /// 0 = all files, n = file n-1
    pub file_sel: usize,
    pub files_list: ListState,
    pub diff: DiffView,
    pub diff_key: Option<(String, usize)>,
    pub focus: Focus,
    pub zoom: bool,
    pub search: String,
}

const PAGE: usize = 300;

fn commit_at(st: &State, i: usize) -> Option<&Commit> {
    st.commits.get(i).and_then(|&r| st.rows[r].commit.as_ref())
}

pub fn selected_commit(st: &State) -> Option<&Commit> {
    commit_at(st, st.selected)
}

pub fn reload(app: &mut App) {
    // looking at the newest commit? keep following the tip after commits, pulls and checkouts
    let keep = selected_commit(&app.history)
        .filter(|_| app.history.selected > 0)
        .map(|c| c.hash.clone());
    let limit = app.history.limit.max(PAGE);
    app.history.limit = limit;
    match app.git.log(&app.history.scope, limit, &app.remotes) {
        Ok(rows) => {
            let st = &mut app.history;
            st.commits = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.commit.is_some())
                .map(|(i, _)| i)
                .collect();
            st.exhausted = st.commits.len() < limit;
            st.rows = rows;
            st.selected = keep
                .and_then(|h| {
                    (0..st.commits.len()).find(|&i| commit_at(st, i).is_some_and(|c| c.hash == h))
                })
                .unwrap_or(0)
                .min(st.commits.len().saturating_sub(1));
            st.detail = None;
            st.diff_key = None;
        }
        Err(e) => app.flash_err(e),
    }
}

pub fn sync(app: &mut App) {
    let Some(commit) = selected_commit(&app.history).cloned() else {
        app.history.detail = None;
        app.history.diff.set_message("No commits yet");
        return;
    };
    let git = &app.git;
    let st = &mut app.history;
    if st.detail.as_ref().map(|d| d.hash.as_str()) != Some(commit.hash.as_str()) {
        let files = git
            .commit_files(&commit.hash, &commit.parents)
            .unwrap_or_default();
        st.detail = Some(Detail {
            hash: commit.hash.clone(),
            parents: commit.parents.clone(),
            body: git.commit_body(&commit.hash),
            files,
        });
        st.file_sel = 0;
        st.diff_key = None;
    }
    let key = (commit.hash.clone(), st.file_sel);
    if st.diff_key.as_ref() != Some(&key) {
        let detail = st.detail.as_ref().expect("detail loaded above");
        let file = if st.file_sel == 0 {
            None
        } else {
            detail.files.get(st.file_sel - 1)
        };
        match git.commit_diff(&commit.hash, &commit.parents, file) {
            Ok(t) if t.trim().is_empty() => st
                .diff
                .set_message("No changes in this commit (empty or merge)"),
            Ok(t) => st.diff.set_text(&t, false),
            Err(e) => st.diff.set_message(e.to_string()),
        }
        st.diff_key = Some(key);
    }
}

pub fn search(app: &mut App, query: String) {
    app.history.search = query;
    find(app, 1, true);
}

fn matches(c: &Commit, q: &str) -> bool {
    let q = q.to_lowercase();
    c.subject.to_lowercase().contains(&q)
        || c.author.to_lowercase().contains(&q)
        || c.hash.starts_with(&q)
        || c.refs.iter().any(|r| r.name.to_lowercase().contains(&q))
}

fn find(app: &mut App, dir: isize, include_current: bool) {
    let q = app.history.search.clone();
    if q.is_empty() {
        return;
    }
    let n = app.history.commits.len() as isize;
    if n == 0 {
        return;
    }
    let start = app.history.selected as isize;
    for step in 0..n {
        let off = if include_current { step } else { step + 1 };
        let i = (start + dir * off).rem_euclid(n) as usize;
        if commit_at(&app.history, i).is_some_and(|c| matches(c, &q)) {
            app.history.selected = i;
            return;
        }
    }
    app.flash_info(format!("No commit matches '{q}'"));
}

fn move_commit(app: &mut App, delta: isize) {
    let len = app.history.commits.len();
    move_sel(&mut app.history.selected, len, delta);
    if !app.history.exhausted && app.history.selected + 25 >= len {
        app.history.limit += PAGE;
        reload(app);
    }
}

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    match app.history.focus {
        Focus::Graph => graph_key(app, key),
        Focus::Files => files_key(app, key),
        Focus::Diff => diff_key(app, key),
    }
}

fn next_focus(st: &mut State, dir: isize) {
    let order: &[Focus] = if st.zoom {
        &[Focus::Files, Focus::Diff]
    } else {
        &[Focus::Graph, Focus::Files, Focus::Diff]
    };
    let i = order.iter().position(|f| *f == st.focus).unwrap_or(0) as isize;
    st.focus = order[(i + dir).rem_euclid(order.len() as isize) as usize];
}

fn graph_key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let Some(commit) = selected_commit(&app.history).cloned() else {
        return matches!(key.code, KeyCode::Char('a') if toggle_scope(app));
    };
    let page = 15;
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => move_commit(app, 1),
        KeyCode::Char('k') | KeyCode::Up => move_commit(app, -1),
        KeyCode::PageDown => move_commit(app, page),
        KeyCode::PageUp => move_commit(app, -page),
        KeyCode::Char('g') | KeyCode::Home => app.history.selected = 0,
        KeyCode::Char('G') | KeyCode::End => {
            app.history.selected = app.history.commits.len().saturating_sub(1);
            if !app.history.exhausted {
                move_commit(app, 0);
            }
        }
        KeyCode::Enter => {
            app.history.zoom = true;
            app.history.focus = Focus::Files;
        }
        KeyCode::Tab => next_focus(&mut app.history, 1),
        KeyCode::BackTab => next_focus(&mut app.history, -1),
        KeyCode::Char('a') => {
            toggle_scope(app);
        }
        KeyCode::Char('/') => {
            let initial = app.history.search.clone();
            app.popup = Some(Popup::Input(
                InputPopup::new(
                    "Search commits",
                    "Matches subject, author, hash or ref name (n / N to repeat)",
                    &initial,
                    Action::HistorySearch,
                )
                .allow_empty(),
            ));
        }
        KeyCode::Char('n') => find(app, 1, false),
        KeyCode::Char('N') => find(app, -1, false),
        KeyCode::Char('c') => {
            app.popup = Some(Popup::Confirm(ConfirmPopup::new(
                "Checkout commit",
                format!(
                    "Check out {} ({})?\n\nHEAD will be detached; create a branch afterwards to keep new work.",
                    commit.short(),
                    truncate(&commit.subject, 40)
                ),
                Action::Git(
                    GitCmd::new(
                        format!("HEAD is now at {}", commit.short()),
                        &["switch", "--detach"],
                    )
                    .arg(commit.hash.clone()),
                ),
            )));
        }
        KeyCode::Char('B') => {
            let h = commit.hash.clone();
            app.popup = Some(Popup::Input(InputPopup::new(
                format!("New branch at {}", commit.short()),
                "Branch name (you will be switched to it)",
                "",
                move |name| {
                    Action::Git(
                        GitCmd::new(
                            format!("Created and switched to '{name}'"),
                            &["switch", "-c"],
                        )
                        .arg(name)
                        .arg(h.clone()),
                    )
                },
            )));
        }
        KeyCode::Char('t') => {
            let h = commit.hash.clone();
            app.popup = Some(Popup::Input(InputPopup::new(
                format!("Tag {}", commit.short()),
                "Tag name",
                "",
                move |name| {
                    Action::Git(
                        GitCmd::new(format!("Created tag '{name}'"), &["tag"])
                            .arg(name)
                            .arg(h.clone()),
                    )
                },
            )));
        }
        KeyCode::Char('C') => {
            let mut cmd = GitCmd::new(
                format!("Cherry-picked {}", commit.short()),
                &["cherry-pick"],
            );
            if commit.is_merge() {
                cmd = cmd.arg("-m").arg("1");
            }
            let cmd = cmd.arg(commit.hash.clone());
            app.popup = Some(Popup::Confirm(ConfirmPopup::new(
                "Cherry-pick",
                format!(
                    "Apply {} onto the current branch?\n\n{}",
                    commit.short(),
                    truncate(&commit.subject, 60)
                ),
                Action::Git(cmd),
            )));
        }
        KeyCode::Char('v') => {
            let mut cmd = GitCmd::new(
                format!("Reverted {}", commit.short()),
                &["revert", "--no-edit"],
            );
            if commit.is_merge() {
                cmd = cmd.arg("-m").arg("1");
            }
            let cmd = cmd.arg(commit.hash.clone());
            app.popup = Some(Popup::Confirm(ConfirmPopup::new(
                "Revert commit",
                format!(
                    "Create a new commit that undoes {}?\n\n{}",
                    commit.short(),
                    truncate(&commit.subject, 60)
                ),
                Action::Git(cmd),
            )));
        }
        KeyCode::Char('R') => {
            let reset = |mode: &str| {
                Action::Git(
                    GitCmd::new(format!("Reset ({mode}) to {}", commit.short()), &["reset"])
                        .arg(format!("--{mode}"))
                        .arg(commit.hash.clone()),
                )
            };
            app.popup = Some(Popup::Menu(MenuPopup::new(
                format!("Reset current branch to {}", commit.short()),
                vec![
                    ("Soft  - keep all changes staged".into(), reset("soft")),
                    (
                        "Mixed - keep changes in the working tree".into(),
                        reset("mixed"),
                    ),
                    ("Hard  - DISCARD all changes".into(), reset("hard")),
                ],
            )));
        }
        KeyCode::Char('y') => {
            copy_to_clipboard(&commit.hash);
            app.flash_ok(format!(
                "Copied {} (needs a terminal with OSC 52 support)",
                commit.short()
            ));
        }
        _ => return false,
    }
    true
}

fn toggle_scope(app: &mut App) -> bool {
    app.history.scope = match app.history.scope {
        LogScope::All => LogScope::Head,
        LogScope::Head => LogScope::All,
    };
    app.history.selected = 0;
    app.history.limit = PAGE;
    reload(app);
    let msg = match app.history.scope {
        LogScope::All => "Showing all branches",
        LogScope::Head => "Showing the current branch only",
    };
    app.flash_info(msg);
    true
}

fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
    let _ = out.flush();
}

fn files_key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let count = app
        .history
        .detail
        .as_ref()
        .map(|d| d.files.len() + 1)
        .unwrap_or(1);
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => move_sel(&mut app.history.file_sel, count, 1),
        KeyCode::Char('k') | KeyCode::Up => move_sel(&mut app.history.file_sel, count, -1),
        KeyCode::Char('g') | KeyCode::Home => app.history.file_sel = 0,
        KeyCode::Char('G') | KeyCode::End => app.history.file_sel = count - 1,
        KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => app.history.focus = Focus::Diff,
        KeyCode::Tab => next_focus(&mut app.history, 1),
        KeyCode::BackTab => next_focus(&mut app.history, -1),
        KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => {
            app.history.zoom = false;
            app.history.focus = Focus::Graph;
        }
        KeyCode::PageDown => app.history.diff.page(1),
        KeyCode::PageUp => app.history.diff.page(-1),
        _ => return false,
    }
    true
}

fn diff_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let diff = &mut app.history.diff;
    match key.code {
        KeyCode::Char('d') if ctrl => diff.half_page(1),
        KeyCode::Char('u') if ctrl => diff.half_page(-1),
        _ if ctrl => return false,
        KeyCode::Esc | KeyCode::Char('h') | KeyCode::BackTab => app.history.focus = Focus::Files,
        KeyCode::Tab => next_focus(&mut app.history, 1),
        KeyCode::Char('j') | KeyCode::Down => diff.scroll_by(1),
        KeyCode::Char('k') | KeyCode::Up => diff.scroll_by(-1),
        KeyCode::PageDown => diff.page(1),
        KeyCode::PageUp => diff.page(-1),
        KeyCode::Char('g') | KeyCode::Home => diff.top(),
        KeyCode::Char('G') | KeyCode::End => diff.bottom(),
        KeyCode::Left => diff.hscroll_by(-4),
        KeyCode::Right => diff.hscroll_by(4),
        KeyCode::Char('n') => diff.next_hunk(),
        KeyCode::Char('N') => diff.prev_hunk(),
        _ => return false,
    }
    true
}

// ------------------------------------------------------------------ drawing

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let opts = app.view_opts();
    let st = &mut app.history;
    if st.zoom {
        draw_detail(st, f, area, opts);
    } else {
        let w = (area.width * 46 / 100).clamp(30.min(area.width), 100);
        let [left, right] =
            Layout::horizontal([Constraint::Length(w), Constraint::Min(10)]).areas(area);
        draw_graph(st, f, left);
        draw_detail(st, f, right, opts);
    }
}

fn graph_spans(
    graph: &str,
    gw: usize,
    is_commit: bool,
    merge: bool,
    head: bool,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut n = 0;
    for (i, c) in graph.trim_end().chars().enumerate() {
        if i >= gw {
            break;
        }
        n += 1;
        let color = theme::GRAPH_COLORS[(i / 2) % theme::GRAPH_COLORS.len()];
        let (ch, style) = match c {
            '*' if is_commit && head => ('◉', Style::new().fg(color).add_modifier(Modifier::BOLD)),
            '*' if merge => ('◆', Style::new().fg(color).add_modifier(Modifier::BOLD)),
            '*' => ('●', Style::new().fg(color)),
            '|' => ('│', Style::new().fg(color)),
            '/' => ('╱', Style::new().fg(color)),
            '\\' => ('╲', Style::new().fg(color)),
            '_' | '-' => ('─', Style::new().fg(color)),
            '.' => ('┬', Style::new().fg(color)),
            other => (other, Style::new()),
        };
        spans.push(Span::styled(ch.to_string(), style));
    }
    spans.push(Span::raw(" ".repeat(gw.saturating_sub(n) + 1)));
    spans
}

fn badge(r: &RefLabel) -> Span<'static> {
    let (fg, bg) = match r.kind {
        RefKind::Head => (Color::Black, Color::White),
        RefKind::Local if r.is_head => (Color::Black, Color::LightGreen),
        RefKind::Local => (Color::Black, Color::Green),
        RefKind::Remote => (Color::Black, Color::Magenta),
        RefKind::Tag => (Color::Black, Color::Yellow),
    };
    let text = match r.kind {
        RefKind::Tag => format!(" ◆ {} ", r.name),
        _ if r.is_head && r.kind == RefKind::Local => format!(" ● {} ", r.name),
        _ => format!(" {} ", r.name),
    };
    let mut style = Style::new().fg(fg).bg(bg);
    if r.is_head {
        style = style.add_modifier(Modifier::BOLD);
    }
    Span::styled(text, style)
}

fn row_line(row: &LogRow, gw: usize, w: usize) -> Line<'static> {
    let Some(c) = &row.commit else {
        return Line::from(graph_spans(&row.graph, gw, false, false, false));
    };
    let mut spans = graph_spans(&row.graph, gw, true, c.is_merge(), c.is_head());
    let mut used = gw + 1;

    spans.push(Span::styled(
        c.short().to_string(),
        Style::new().fg(Color::Yellow),
    ));
    spans.push(Span::raw(" "));
    used += 8;

    for r in &c.refs {
        let b = badge(r);
        let bw = width(&b.content);
        if used + bw + 10 > w {
            break;
        }
        used += bw + 1;
        spans.push(b);
        spans.push(Span::raw(" "));
    }

    let right = if w > 90 {
        format!("{}  {}", truncate(&c.author, 16), c.rel_date)
    } else {
        String::new()
    };
    let right_w = width(&right);
    let subject_w = w.saturating_sub(used + right_w + 2);
    let subject = truncate(&c.subject, subject_w);
    used += width(&subject);
    spans.push(Span::raw(subject));
    if right_w > 0 {
        let gap = w.saturating_sub(used + right_w + 1);
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(right, theme::muted()));
    }
    Line::from(spans)
}

fn draw_graph(st: &mut State, f: &mut Frame, area: Rect) {
    let focused = st.focus == Focus::Graph;
    let scope = match st.scope {
        LogScope::All => "all branches",
        LogScope::Head => "current branch",
    };
    let more = if st.exhausted { "" } else { "+" };
    let mut block = pane_block(title(format!("History · {scope}"), focused), focused).title_bottom(
        Line::styled(
            format!(" {}/{}{} ", st.selected + 1, st.commits.len(), more),
            theme::muted(),
        ),
    );
    if !st.search.is_empty() {
        block = block.title_top(
            Line::styled(format!(" / {} ", st.search), Style::new().fg(theme::WARN))
                .right_aligned(),
        );
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    if st.rows.is_empty() {
        f.render_widget(
            Paragraph::new("No commits yet")
                .alignment(Alignment::Center)
                .style(theme::muted()),
            inner,
        );
        return;
    }

    let w = inner.width as usize;
    let gw = st
        .rows
        .iter()
        .map(|r| r.graph.trim_end().chars().count())
        .max()
        .unwrap_or(2)
        .clamp(2, (w / 3).max(4));
    let items: Vec<ListItem> = st
        .rows
        .iter()
        .map(|r| ListItem::new(row_line(r, gw, w)))
        .collect();
    let sel_row = st.commits.get(st.selected).copied();
    st.list.select(sel_row);
    f.render_stateful_widget(
        List::new(items).highlight_style(theme::selected()),
        inner,
        &mut st.list,
    );
}

fn detail_info(c: &Commit, d: &Detail) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(vec![
            Span::styled("commit ", theme::muted()),
            Span::styled(c.hash.clone(), Style::new().fg(Color::Yellow)),
        ]),
        Line::from(vec![
            Span::styled("Author  ", theme::muted()),
            Span::styled(c.author.clone(), theme::bold()),
            Span::styled(format!(" <{}>", c.email), theme::muted()),
        ]),
        Line::from(vec![
            Span::styled("Date    ", theme::muted()),
            Span::raw(c.date.clone()),
            Span::styled(format!("  ({})", c.rel_date), theme::muted()),
        ]),
    ];
    if !d.parents.is_empty() {
        let p: Vec<String> = d
            .parents
            .iter()
            .map(|p| p[..p.len().min(7)].to_string())
            .collect();
        let mut spans = vec![
            Span::styled("Parents ", theme::muted()),
            Span::styled(p.join(" "), Style::new().fg(Color::Yellow)),
        ];
        if c.is_merge() {
            spans.push(Span::styled("  (merge)", Style::new().fg(Color::Magenta)));
        }
        lines.push(Line::from(spans));
    }
    if !c.refs.is_empty() {
        let mut spans = vec![Span::styled("Refs    ", theme::muted())];
        for r in &c.refs {
            spans.push(badge(r));
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
    }
    lines.push(Line::raw(""));
    let mut body = d.body.lines();
    if let Some(subject) = body.next() {
        lines.push(Line::styled(subject.to_string(), theme::bold()));
    }
    for l in body {
        lines.push(Line::raw(l.to_string()));
    }
    lines
}

fn draw_detail(st: &mut State, f: &mut Frame, area: Rect, opts: ViewOpts) {
    let (Some(commit), Some(detail)) = (selected_commit(st).cloned(), st.detail.as_ref()) else {
        f.render_widget(pane_block(title("Commit", false), false), area);
        return;
    };

    let info = detail_info(&commit, detail);
    let info_h = (info.len() as u16 + 2).clamp(5, if st.zoom { 16 } else { 12 });
    let files_h = ((detail.files.len() as u16 + 1).min(8) + 2).max(3);
    let [info_a, files_a, diff_a] = Layout::vertical([
        Constraint::Length(info_h.min(area.height / 2)),
        Constraint::Length(files_h.min(area.height / 3)),
        Constraint::Min(4),
    ])
    .areas(area);

    let block = pane_block(title(format!("Commit {}", commit.short()), false), false);
    let inner = block.inner(info_a);
    f.render_widget(block, info_a);
    f.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), inner);

    // files
    let files_focus = st.focus == Focus::Files;
    let total_a: u32 = detail.files.iter().filter_map(|f| f.added).sum();
    let total_d: u32 = detail.files.iter().filter_map(|f| f.deleted).sum();
    let fblock = pane_block(
        title(
            format!("Files changed ({})", detail.files.len()),
            files_focus,
        ),
        files_focus,
    );
    let finner = fblock.inner(files_a);
    f.render_widget(fblock, files_a);
    let fw = finner.width as usize;
    let mut items: Vec<ListItem> = vec![ListItem::new(Line::from(vec![
        Span::styled(" ≡ ", theme::muted()),
        Span::raw("All files"),
        Span::styled(format!("  +{total_a}"), Style::new().fg(theme::OK)),
        Span::styled(format!(" −{total_d}"), Style::new().fg(theme::ERR)),
    ]))];
    for file in &detail.files {
        let stats = match (file.added, file.deleted) {
            (Some(a), Some(d)) => format!("+{a} −{d}"),
            _ => "binary".to_string(),
        };
        let name = match &file.old_path {
            Some(o) => format!("{o} → {}", file.path),
            None => file.path.clone(),
        };
        let name = crate::util::shorten_left(&name, fw.saturating_sub(6 + width(&stats)));
        let pad = fw.saturating_sub(4 + width(&name) + width(&stats));
        items.push(ListItem::new(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                file.status.to_string(),
                Style::new()
                    .fg(theme::status_color(file.status))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::raw(name),
            Span::raw(" ".repeat(pad)),
            Span::styled(stats, theme::muted()),
        ])));
    }
    st.files_list.select(Some(st.file_sel));
    f.render_stateful_widget(
        List::new(items).highlight_style(if files_focus {
            theme::selected()
        } else {
            Style::new().bg(theme::SEL_BG)
        }),
        finner,
        &mut st.files_list,
    );

    // diff
    let diff_focus = st.focus == Focus::Diff;
    let name = if st.file_sel == 0 {
        "all files".to_string()
    } else {
        detail
            .files
            .get(st.file_sel - 1)
            .map(|f| f.path.clone())
            .unwrap_or_default()
    };
    diffview::render(
        f,
        diff_a,
        &mut st.diff,
        title(format!("Diff — {name}"), diff_focus),
        diff_focus,
        opts,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::TestRepo;

    fn press(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn repo_with_history() -> (TestRepo, App) {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "first commit");
        r.sh(&["switch", "-q", "-c", "feature"]);
        r.commit_file("b.txt", "b\n", "feature work");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("c.txt", "c\n", "main work");
        r.sh(&["merge", "-q", "--no-ff", "--no-edit", "feature"]);
        let app = App::new(r.git.clone());
        (r, app)
    }

    #[test]
    fn loads_graph_and_detail() {
        let (_r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        assert_eq!(app.history.commits.len(), 4);
        let d = app.history.detail.as_ref().unwrap();
        assert!(d.parents.len() == 2, "top commit is the merge");
        assert!(selected_commit(&app.history).unwrap().is_merge());
    }

    #[test]
    fn navigation_updates_detail_and_files() {
        let (_r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        app.on_key(press('j'));
        app.on_key(press('j'));
        let c = selected_commit(&app.history).unwrap();
        assert!(["feature work", "main work"].contains(&c.subject.as_str()));
        let d = app.history.detail.as_ref().unwrap();
        assert_eq!(d.files.len(), 1);
        assert!(!app.history.diff.diff.is_empty());
    }

    #[test]
    fn search_jumps_to_match() {
        let (_r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        app.exec(Action::HistorySearch("first".into()));
        assert_eq!(
            selected_commit(&app.history).unwrap().subject,
            "first commit"
        );
    }

    #[test]
    fn scope_toggle_reloads() {
        let (r, mut app) = repo_with_history();
        r.sh(&["switch", "-q", "-c", "side", "HEAD~1"]);
        r.commit_file("s.txt", "s\n", "side only");
        app.refresh_all();
        app.set_tab(crate::app::Tab::History);
        let all = app.history.commits.len();
        app.on_key(press('a'));
        assert_eq!(app.history.scope, LogScope::Head);
        assert!(app.history.commits.len() < all);
    }
}
