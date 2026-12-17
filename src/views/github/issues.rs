//! Issues: a list on the left, the description and comments on the right.

use std::time::Instant;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::pulls::strip_html_comments;
use super::text::{self, TLine, TextView};
use super::{
    DEBOUNCE, Listing, REFRESH_AFTER, clip, copy_to_clipboard, draw_listing, labels_text,
    list_title, nav, next_page, request, scroll_keys,
};
use crate::action::{Action, GhCmd};
use crate::app::App;
use crate::cache::Lru;
use crate::gh::query::{IssueQuery, IssueScope, IssueState, Paged};
use crate::gh::{Issue, IssueDetail, ago};
use crate::hits::Pane;
use crate::jobs::GhData;
use crate::panes::{self, Divider};
use crate::popup::{BodyPopup, ConfirmPopup, InputPopup, MenuPopup, Popup};
use crate::theme;
use crate::views::title;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Focus {
    #[default]
    List,
    Detail,
}

#[derive(Default)]
pub struct State {
    pub list: Listing<Issue>,
    pub query: IssueQuery,
    pub focus: Focus,
    pub text: TextView,
    pub detail: Option<IssueDetail>,
    pub detail_error: Option<String>,
    shown: Option<String>,
    details: Lru<String, IssueDetail, 32>,
    want: Option<(String, Instant)>,
}

impl State {
    pub fn expire(&mut self) {
        self.list.expire();
        self.details.clear();
        self.shown = None;
        self.want = None;
    }
}

fn current(app: &App) -> Option<Issue> {
    app.github.issues.list.current().cloned()
}

pub(super) fn ensure_list(app: &mut App) {
    // a repository can have issues switched off
    if repo_has_no_issues(app) {
        let key = app.github.issues.query.key();
        if app.github.issues.list.loaded.is_none() {
            app.github
                .issues
                .list
                .set(key, Vec::new(), |i| i.number.to_string());
        }
        return;
    }
    let st = &mut app.github.issues;
    next_page(&mut st.query, &st.list);
    let q = app.github.issues.query.clone();
    let key = q.key();
    if app.github.issues.list.stale(&key, REFRESH_AFTER) {
        request(app, key, move |gh| Ok(GhData::Issues(gh.issue_list(&q)?)));
    }
}

fn repo_has_no_issues(app: &App) -> bool {
    app.gh.avail.ready().is_some_and(|i| !i.issues_enabled)
}

pub fn sync(app: &mut App) {
    ensure_list(app);
    let st = &mut app.github.issues;
    let Some(issue) = st.list.current().cloned() else {
        st.shown = None;
        st.detail = None;
        let msg = if st.list.loaded.is_some() {
            "No issues match"
        } else {
            "Loading…"
        };
        st.text.set_message(msg);
        return;
    };
    let key = issue.version();
    if st.shown.as_deref() != Some(key.as_str()) {
        st.shown = Some(key.clone());
        st.detail = st.details.get(&key).cloned();
        st.detail_error = None;
        st.want = None;
        rebuild_text(st, &issue, true);
        if st.detail.is_none() {
            st.want = Some((key, Instant::now()));
        }
    }
    if !app.jobs.enabled {
        spawn_wanted(app, false);
    }
}

fn spawn_wanted(app: &mut App, debounce: bool) {
    let Some(issue) = current(app) else { return };
    let key = issue.version();
    if let Some((k, since)) = app.github.issues.want.clone()
        && k == key
        && (!debounce || since.elapsed() >= DEBOUNCE)
    {
        app.github.issues.want = None;
        let n = issue.number;
        request(app, format!("issue:{key}"), move |gh| {
            Ok(GhData::IssueDetail(Box::new(gh.issue_detail(n)?)))
        });
    }
}

pub fn poll(app: &mut App) {
    ensure_list(app);
    spawn_wanted(app, true);
}

pub fn on_list(app: &mut App, key: String, rows: Vec<Issue>) {
    let st = &mut app.github.issues;
    if key != st.query.key() {
        return;
    }
    st.list.set(key, rows, |i| i.number.to_string());
}

pub fn on_detail(app: &mut App, key: &str, detail: IssueDetail) {
    let Some(version) = key.strip_prefix("issue:") else {
        return;
    };
    let st = &mut app.github.issues;
    st.details.insert(version.to_string(), detail.clone());
    if st.shown.as_deref() == Some(version) {
        st.detail = Some(detail);
        st.detail_error = None;
        if let Some(i) = st.list.current().cloned() {
            rebuild_text(st, &i, false);
        }
    }
}

pub fn on_error(app: &mut App, key: &str, message: String) {
    let st = &mut app.github.issues;
    if key.starts_with("issues:") {
        if key == st.query.key() {
            st.list.fail(key.to_string(), message);
        }
    } else if let Some(v) = key.strip_prefix("issue:")
        && st.shown.as_deref() == Some(v)
    {
        st.detail_error = Some(message);
        if let Some(i) = st.list.current().cloned() {
            rebuild_text(st, &i, false);
        }
    }
}

fn overview(issue: &Issue, detail: Option<&IssueDetail>, error: Option<&str>) -> Vec<TLine> {
    let mut out = vec![TLine::Text(
        format!("#{} {}", issue.number, issue.title),
        theme::bold(),
    )];
    let (label, color) = if issue.is_open() {
        ("OPEN", theme::OK)
    } else {
        ("CLOSED", Color::Magenta)
    };
    out.push(TLine::Spans(Line::from(vec![Span::styled(
        format!(" {label} "),
        Style::new()
            .fg(Color::Black)
            .bg(color)
            .add_modifier(Modifier::BOLD),
    )])));
    let by = if issue.author.login.is_empty() {
        "someone"
    } else {
        &issue.author.login
    };
    out.push(TLine::muted(format!(
        "{by} · updated {} ago",
        ago(&issue.updated_at)
    )));
    if !issue.assignees.is_empty() {
        let who: Vec<&str> = issue.assignees.iter().map(|a| a.login.as_str()).collect();
        out.push(TLine::muted(format!("Assigned to {}", who.join(", "))));
    }
    if !issue.labels.is_empty() {
        out.push(TLine::muted(labels_text(&issue.labels)));
    }
    let Some(d) = detail else {
        out.push(TLine::Blank);
        match error {
            Some(e) => out.push(TLine::Text(
                format!("Could not load the details: {e}"),
                Style::new().fg(theme::ERR),
            )),
            None => out.push(TLine::muted("Loading the description and comments…")),
        }
        return out;
    };
    let head = |name: String| {
        TLine::Spans(Line::styled(
            name,
            Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
        ))
    };
    out.push(TLine::Blank);
    out.push(head("Description".into()));
    let body = strip_html_comments(&d.body);
    if body.trim().is_empty() {
        out.push(TLine::muted("No description provided."));
    } else {
        out.push(TLine::text(body.trim().to_string()));
    }
    if !d.comments.is_empty() {
        out.push(TLine::Blank);
        out.push(head(format!("Comments ({})", d.comments.len())));
        for c in &d.comments {
            out.push(TLine::Blank);
            out.push(TLine::Spans(Line::from(vec![
                Span::styled(c.author.login.clone(), theme::bold()),
                Span::styled(format!("  {} ago", ago(&c.created_at)), theme::muted()),
            ])));
            out.push(TLine::text(strip_html_comments(&c.body).trim().to_string()));
        }
    }
    out
}

fn rebuild_text(st: &mut State, issue: &Issue, top: bool) {
    let lines = overview(issue, st.detail.as_ref(), st.detail_error.as_deref());
    st.text.set(lines, top);
}

// -------------------------------------------------------------------------- keys

fn apply_query(app: &mut App, change: impl FnOnce(&mut IssueQuery)) {
    let st = &mut app.github.issues;
    change(&mut st.query);
    st.query.more = 0;
    st.list.expire();
    st.list.selected = 0;
    st.shown = None;
}

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let st = &mut app.github.issues;
    if st.focus == Focus::Detail {
        if scroll_keys(&mut st.text, key) {
            return true;
        }
        if matches!(
            key.code,
            KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left | KeyCode::Tab
        ) {
            st.focus = Focus::List;
            return true;
        }
    } else {
        let len = st.list.items.len();
        if !ctrl && nav(&mut st.list.selected, len, key) {
            return true;
        }
        if matches!(
            key.code,
            KeyCode::Tab | KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right
        ) {
            if len > 0 {
                st.focus = Focus::Detail;
            }
            return true;
        }
    }
    if ctrl {
        return false;
    }
    match key.code {
        KeyCode::Char('s') => {
            apply_query(app, |q| q.state = q.state.next());
            let label = app.github.issues.query.state.flag();
            app.flash_info(format!("Showing {label} issues"));
            return true;
        }
        KeyCode::Char('a') => {
            apply_query(app, |q| q.scope = q.scope.next());
            let label = app.github.issues.query.scope.label();
            app.flash_info(format!("Showing issues of: {label}"));
            return true;
        }
        KeyCode::Char('/') => {
            let initial = app.github.issues.query.search.clone();
            app.popup = Some(Popup::Input(
                InputPopup::new(
                    "Search issues",
                    "GitHub search words, e.g. `crash label:bug`. Empty shows everything.",
                    &initial,
                    |text| {
                        Action::Custom(Box::new(move |app: &mut App| {
                            apply_query(app, |q| q.search = text);
                        }))
                    },
                )
                .allow_empty(),
            ));
            return true;
        }
        KeyCode::Char('n') => {
            new_issue(app);
            return true;
        }
        _ => {}
    }
    let Some(issue) = current(app) else {
        return false;
    };
    let n = issue.number.to_string();
    match key.code {
        KeyCode::Char('C') => {
            let n = n.clone();
            app.popup = Some(Popup::Body(BodyPopup::new(
                format!("Comment on #{n}"),
                "Markdown is fine.",
                "",
                move |text| {
                    Action::Gh(
                        GhCmd::new(
                            format!("Commented on #{n}"),
                            &["issue", "comment", &n, "--body-file", "-"],
                        )
                        .stdin(text),
                    )
                },
            )));
        }
        KeyCode::Char('x') => {
            if issue.is_open() {
                app.popup = Some(Popup::Confirm(ConfirmPopup::new(
                    format!("Close #{n}"),
                    format!("{}\n\nClose this issue?", issue.title),
                    Action::Gh(GhCmd::new(format!("Closed #{n}"), &["issue", "close", &n])),
                )));
            } else {
                app.exec(Action::Gh(GhCmd::new(
                    format!("Reopened #{n}"),
                    &["issue", "reopen", &n],
                )));
            }
        }
        KeyCode::Char('B') => {
            app.popup = Some(Popup::Input(
                InputPopup::new(
                    format!("Branch for #{n}"),
                    "Branch name (empty lets GitHub pick one). It is created and checked out.",
                    "",
                    move |name| {
                        let mut cmd = GhCmd::new(
                            format!("Created a branch for #{n} and checked it out"),
                            &["issue", "develop", &n, "--checkout"],
                        );
                        if !name.is_empty() {
                            cmd = cmd.arg("--name").arg(name);
                        }
                        Action::Gh(cmd)
                    },
                )
                .allow_empty(),
            ));
        }
        KeyCode::Char('e') => edit_menu(app, issue),
        KeyCode::Char('o') => app.exec(Action::Gh(
            GhCmd::new("Opened in the browser", &["issue", "view", &n, "--web"])
                .url(issue.url.clone()),
        )),
        KeyCode::Char('y') => {
            copy_to_clipboard(&issue.url);
            app.flash_ok("Copied the link to the issue");
        }
        _ => return false,
    }
    true
}

fn new_issue(app: &mut App) {
    if repo_has_no_issues(app) {
        app.flash_err("This repository has issues switched off");
        return;
    }
    app.popup = Some(Popup::Input(InputPopup::new(
        "New issue",
        "Title",
        "",
        |title| {
            Action::Custom(Box::new(move |app: &mut App| {
                app.popup = Some(Popup::Body(
                    BodyPopup::new(
                        format!("Describe: {title}"),
                        "Optional. Ctrl+S creates the issue.",
                        "",
                        move |body| {
                            Action::Gh(
                                GhCmd::new(
                                    "Created the issue",
                                    &["issue", "create", "--title", &title, "--body-file", "-"],
                                )
                                .stdin(body),
                            )
                        },
                    )
                    .allow_empty(),
                ));
            }))
        },
    )));
}

fn edit_menu(app: &mut App, issue: Issue) {
    let n = issue.number.to_string();
    let body = app
        .github
        .issues
        .detail
        .as_ref()
        .map(|d| d.body.clone())
        .unwrap_or_default();
    let input = |title: &'static str,
                 hint: &'static str,
                 initial: String,
                 make: Box<dyn Fn(String) -> Action>| {
        Action::Custom(Box::new(move |app: &mut App| {
            app.popup = Some(Popup::Input(InputPopup::new(title, hint, &initial, make)));
        }))
    };
    let (n1, n2, n3, n4, n5) = (n.clone(), n.clone(), n.clone(), n.clone(), n.clone());
    let items = vec![
        (
            "Edit the title".to_string(),
            input(
                "Issue title",
                "The new title",
                issue.title.clone(),
                Box::new(move |t| {
                    Action::Gh(GhCmd::new(
                        format!("Renamed #{n1}"),
                        &["issue", "edit", &n1, "--title", &t],
                    ))
                }),
            ),
        ),
        (
            "Edit the description…".to_string(),
            Action::Custom(Box::new(move |app: &mut App| {
                let n = n2.clone();
                app.popup = Some(Popup::Body(
                    BodyPopup::new(
                        format!("Description of #{n}"),
                        "Ctrl+S saves.",
                        &body,
                        move |text| {
                            Action::Gh(
                                GhCmd::new(
                                    format!("Updated the description of #{n}"),
                                    &["issue", "edit", &n, "--body-file", "-"],
                                )
                                .stdin(text),
                            )
                        },
                    )
                    .allow_empty(),
                ));
            })),
        ),
        (
            "Add a label".to_string(),
            input(
                "Add a label",
                "Name of an existing label",
                String::new(),
                Box::new(move |l| {
                    Action::Gh(GhCmd::new(
                        format!("Added label '{l}'"),
                        &["issue", "edit", &n3, "--add-label", &l],
                    ))
                }),
            ),
        ),
        (
            "Remove a label".to_string(),
            input(
                "Remove a label",
                "Name of the label",
                String::new(),
                Box::new(move |l| {
                    Action::Gh(GhCmd::new(
                        format!("Removed label '{l}'"),
                        &["issue", "edit", &n4, "--remove-label", &l],
                    ))
                }),
            ),
        ),
        (
            "Assign to…".to_string(),
            input(
                "Assign the issue",
                "GitHub user name (@me for yourself)",
                "@me".to_string(),
                Box::new(move |u| {
                    Action::Gh(GhCmd::new(
                        format!("Assigned #{n5} to {u}"),
                        &["issue", "edit", &n5, "--add-assignee", &u],
                    ))
                }),
            ),
        ),
    ];
    app.popup = Some(Popup::Menu(MenuPopup::new(format!("Edit #{n}"), items)));
}

// ---------------------------------------------------------------------- drawing

fn row(issue: &Issue, w: usize) -> Vec<Line<'static>> {
    let (glyph, color) = if issue.is_open() {
        ("●", theme::OK)
    } else {
        ("✓", Color::Magenta)
    };
    let num = format!("#{} ", issue.number);
    let first = Line::from(vec![
        Span::styled(format!(" {glyph} "), Style::new().fg(color)),
        Span::styled(num.clone(), theme::muted()),
        Span::raw(clip(
            &issue.title,
            w.saturating_sub(4 + num.chars().count()),
        )),
    ]);
    let who = if issue.author.login.is_empty() {
        "?"
    } else {
        &issue.author.login
    };
    let mut meta = format!("{who} · {}", ago(&issue.updated_at));
    if !issue.labels.is_empty() {
        meta.push_str(&format!(" · {}", labels_text(&issue.labels)));
    }
    vec![
        first,
        Line::from(vec![
            Span::raw("   "),
            Span::styled(clip(&meta, w.saturating_sub(3)), theme::muted()),
        ]),
    ]
}

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let default = (area.width * 40 / 100).clamp(30.min(area.width), 80);
    let saved = app.settings.splits.get(Divider::Github);
    let w = panes::columns(&mut app.hits, Divider::Github, area, saved, default);
    let [left, right] =
        Layout::horizontal([Constraint::Length(w), Constraint::Min(10)]).areas(area);

    let focused = app.github.issues.focus == Focus::List;
    let loading = super::busy(app);
    let q = &app.github.issues.query;
    let mut name = format!("Issues · {}", q.state.flag());
    if q.scope != IssueScope::Everyone {
        name.push_str(&format!(" · {}", q.scope.label()));
    }
    if !q.search.is_empty() {
        name.push_str(&format!(" · “{}”", q.search));
    }
    let title_line = list_title(
        &name,
        &app.github.issues.list,
        loading,
        focused,
        app.frame,
        app.github.issues.query.limit(),
    );
    let empty = if repo_has_no_issues(app) {
        "Issues are switched off for this repository."
    } else if q.state == IssueState::Open {
        "No open issues. Press n to open one, s for other states."
    } else {
        "Nothing matches. Press s or a to change the filter."
    };
    draw_listing(
        f,
        &mut app.hits,
        left,
        title_line,
        focused,
        &mut app.github.issues.list,
        loading,
        2,
        empty,
        row,
    );

    let detail_focus = app.github.issues.focus == Focus::Detail;
    let ttl = match current(app) {
        Some(i) => title(format!("Issue #{}", i.number), detail_focus),
        None => title("Issue", detail_focus),
    };
    text::render(
        f,
        &mut app.hits,
        Pane::GhText,
        right,
        &mut app.github.issues.text,
        ttl,
        detail_focus,
    );
}
