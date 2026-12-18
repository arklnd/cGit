//! Pull requests: a list on the left; the description, checks, reviews and comments or the
//! diff on the right. Merging, reviewing, checking out and creating go through `gh`.

use std::time::Instant;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::text::{self, TLine, TextView};
use super::{
    DEBOUNCE, Listing, REFRESH_AFTER, clip, copy_to_clipboard, draw_listing, labels_text,
    list_title, nav, next_page, repo_info, request, scroll_keys,
};
use crate::action::{Action, GhCmd, GitCmd, Step};
use crate::app::App;
use crate::cache::Lru;
use crate::diffview::{self, DiffSlot, DiffView};
use crate::gh::query::{Paged, PrQuery, PrScope, PrState};
use crate::gh::{Bucket, CheckCounts, Pr, PrFull, ago};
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
    /// The right pane: the overview or, with `show_diff`, the diff.
    Detail,
}

#[derive(Default)]
pub struct State {
    pub list: Listing<Pr>,
    pub query: PrQuery,
    pub focus: Focus,
    pub text: TextView,
    pub diff: DiffView,
    /// The right pane shows the diff instead of the overview.
    pub show_diff: bool,
    pub detail: Option<PrFull>,
    pub detail_error: Option<String>,
    /// The version of the pull request that `text` and `detail` belong to.
    shown: Option<String>,
    details: Lru<String, PrFull, 32>,
    diffs: Lru<String, String, 8>,
    diff_key: Option<String>,
    diff_pending: bool,
    want: Option<(String, Instant)>,
    want_diff: Option<(String, Instant)>,
}

impl State {
    pub fn expire(&mut self) {
        self.list.expire();
        self.details.clear();
        self.diffs.clear();
        self.shown = None;
        self.diff_key = None;
        self.want = None;
        self.want_diff = None;
    }
}

fn current(app: &App) -> Option<Pr> {
    app.github.pulls.list.current().cloned()
}

// ----------------------------------------------------------------------- loading

pub(super) fn ensure_list(app: &mut App) {
    let st = &mut app.github.pulls;
    next_page(&mut st.query, &st.list);
    let q = app.github.pulls.query.clone();
    let key = q.key();
    if app.github.pulls.list.stale(&key, REFRESH_AFTER) {
        request(app, key, move |gh| Ok(GhData::Pulls(gh.pr_list(&q)?)));
    }
}

pub fn sync(app: &mut App) {
    ensure_list(app);
    let st = &mut app.github.pulls;
    let Some(pr) = st.list.current().cloned() else {
        st.shown = None;
        st.detail = None;
        st.diff_key = None;
        let msg = if st.list.loaded.is_some() {
            "No pull requests match"
        } else {
            "Loading…"
        };
        st.text.set_message(msg);
        st.diff.set_message(msg);
        return;
    };
    let key = pr.version();
    if st.shown.as_deref() != Some(key.as_str()) {
        st.shown = Some(key.clone());
        st.detail = st.details.get(&key).cloned();
        st.detail_error = None;
        st.diff_key = None;
        st.diff_pending = false;
        st.want = None;
        st.want_diff = None;
        rebuild_text(st, &pr, true);
        if st.detail.is_none() {
            st.want = Some((key.clone(), Instant::now()));
        }
    }
    if st.show_diff && st.diff_key.as_deref() != Some(key.as_str()) {
        st.diff_key = Some(key.clone());
        if let Some(t) = st.diffs.get(&key).cloned() {
            show_diff(&mut st.diff, &t);
        } else {
            st.diff.set_message("Loading diff…");
            st.diff_pending = true;
            st.want_diff = Some((key, Instant::now()));
        }
    }
    // without background threads there is nothing to wait for
    if !app.jobs.enabled {
        spawn_wanted(app, false);
    }
}

fn show_diff(view: &mut DiffView, text: &str) {
    if text.trim().is_empty() {
        view.set_message("This pull request has no textual changes");
    } else {
        view.set_text(text, false);
    }
}

/// Start the requests the selection is waiting for, once it has rested.
fn spawn_wanted(app: &mut App, debounce: bool) {
    let Some(pr) = current(app) else { return };
    let key = pr.version();
    let ready = |since: Instant| !debounce || since.elapsed() >= DEBOUNCE;
    if let Some((k, since)) = app.github.pulls.want.clone()
        && k == key
        && ready(since)
    {
        app.github.pulls.want = None;
        let n = pr.number;
        request(app, format!("pr:{key}"), move |gh| {
            Ok(GhData::PrDetail(Box::new(gh.pr_detail(n)?)))
        });
    }
    if let Some((k, since)) = app.github.pulls.want_diff.clone()
        && k == key
        && ready(since)
    {
        app.github.pulls.want_diff = None;
        let n = pr.number;
        request(app, format!("prdiff:{key}"), move |gh| {
            Ok(GhData::PrDiff(gh.pr_diff(n)?))
        });
    }
}

pub fn poll(app: &mut App) {
    ensure_list(app);
    spawn_wanted(app, true);
}

pub fn on_list(app: &mut App, key: String, rows: Vec<Pr>) {
    let st = &mut app.github.pulls;
    if key != st.query.key() {
        return; // the filter changed while it was loading
    }
    st.list.set(key, rows, |p| p.number.to_string());
}

pub fn on_detail(app: &mut App, key: &str, full: PrFull) {
    let Some(version) = key.strip_prefix("pr:") else {
        return;
    };
    let st = &mut app.github.pulls;
    st.details.insert(version.to_string(), full.clone());
    if st.shown.as_deref() == Some(version) {
        st.detail = Some(full);
        st.detail_error = None;
        if let Some(pr) = st.list.current().cloned() {
            rebuild_text(st, &pr, false);
        }
    }
}

pub fn on_diff(app: &mut App, key: &str, text: String) {
    let Some(version) = key.strip_prefix("prdiff:") else {
        return;
    };
    let st = &mut app.github.pulls;
    st.diffs.insert(version.to_string(), text.clone());
    if st.diff_key.as_deref() == Some(version) && st.diff_pending {
        st.diff_pending = false;
        show_diff(&mut st.diff, &text);
    }
}

pub fn on_error(app: &mut App, key: &str, message: String) {
    let st = &mut app.github.pulls;
    if key.starts_with("pulls:") {
        if key == st.query.key() {
            st.list.fail(key.to_string(), message);
        }
    } else if let Some(v) = key.strip_prefix("prdiff:") {
        if st.diff_key.as_deref() == Some(v) {
            st.diff_pending = false;
            st.diff.set_message(message);
        }
    } else if let Some(v) = key.strip_prefix("pr:")
        && st.shown.as_deref() == Some(v)
    {
        st.detail_error = Some(message);
        if let Some(pr) = st.list.current().cloned() {
            rebuild_text(st, &pr, false);
        }
    }
}

// ---------------------------------------------------------------------- overview

fn chip(text: &str, color: Color) -> Span<'static> {
    Span::styled(
        format!(" {text} "),
        Style::new()
            .fg(Color::Black)
            .bg(color)
            .add_modifier(Modifier::BOLD),
    )
}

fn state_chip(pr: &Pr) -> Span<'static> {
    match (pr.state.as_str(), pr.is_draft) {
        ("OPEN", true) => chip("DRAFT", Color::Gray),
        ("OPEN", false) => chip("OPEN", theme::OK),
        ("MERGED", _) => chip("MERGED", Color::Magenta),
        ("CLOSED", _) => chip("CLOSED", theme::ERR),
        (other, _) => chip(other, Color::Gray),
    }
}

fn review_label(decision: &str) -> Option<(&'static str, Color)> {
    match decision {
        "APPROVED" => Some(("approved", theme::OK)),
        "CHANGES_REQUESTED" => Some(("changes requested", theme::ERR)),
        "REVIEW_REQUIRED" => Some(("review required", theme::WARN)),
        _ => None,
    }
}

/// Remove `<!-- comments -->`, which pull request templates are full of.
pub fn strip_html_comments(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn section(out: &mut Vec<TLine>, name: &str) {
    out.push(TLine::Blank);
    out.push(TLine::Spans(Line::styled(
        name.to_string(),
        Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
    )));
}

fn bucket_span(b: Bucket) -> Span<'static> {
    let (glyph, color) = super::bucket_style(b);
    Span::styled(format!("{glyph} "), Style::new().fg(color))
}

fn overview(pr: &Pr, full: Option<&PrFull>, error: Option<&str>) -> Vec<TLine> {
    let mut out = vec![TLine::Text(
        format!("#{} {}", pr.number, pr.title),
        theme::bold(),
    )];
    let mut chips = vec![state_chip(pr)];
    if let Some((label, color)) = review_label(&pr.review_decision) {
        chips.push(Span::raw(" "));
        chips.push(Span::styled(format!("● {label}"), Style::new().fg(color)));
    }
    match pr.mergeable.as_str() {
        "CONFLICTING" => {
            chips.push(Span::raw(" "));
            chips.push(Span::styled("✗ has conflicts", Style::new().fg(theme::ERR)));
        }
        "MERGEABLE" if pr.is_open() => {
            chips.push(Span::raw(" "));
            chips.push(Span::styled("✓ can be merged", Style::new().fg(theme::OK)));
        }
        _ => {}
    }
    out.push(TLine::Spans(Line::from(chips)));
    let by = if pr.author.login.is_empty() {
        "someone"
    } else {
        &pr.author.login
    };
    out.push(TLine::muted(format!(
        "{by} wants to merge {} into {} · updated {} ago",
        pr.head_ref_name,
        pr.base_ref_name,
        ago(&pr.updated_at)
    )));
    if !pr.labels.is_empty() {
        out.push(TLine::muted(labels_text(&pr.labels)));
    }
    if let Some(f) = full {
        let d = &f.detail;
        out.push(TLine::Spans(Line::from(vec![
            Span::styled(format!("+{}", d.additions), Style::new().fg(theme::OK)),
            Span::raw(" "),
            Span::styled(format!("−{}", d.deletions), Style::new().fg(theme::ERR)),
            Span::styled(
                format!(
                    " in {} file{}",
                    d.changed_files,
                    if d.changed_files == 1 { "" } else { "s" }
                ),
                theme::muted(),
            ),
        ])));
        if !d.review_requests.is_empty() {
            let who: Vec<String> = d
                .review_requests
                .iter()
                .map(|r| {
                    if r.login.is_empty() {
                        r.name.clone()
                    } else {
                        r.login.clone()
                    }
                })
                .collect();
            out.push(TLine::muted(format!(
                "Review requested from {}",
                who.join(", ")
            )));
        }
    }

    // checks: the detailed list when it is there, else what the list already told us
    let counts = CheckCounts::of(&pr.status_check_rollup);
    let have_checks = full.is_some_and(|f| !f.checks.is_empty());
    if have_checks || !counts.is_empty() {
        section(&mut out, "Checks");
        if let Some(f) = full.filter(|f| !f.checks.is_empty()) {
            for c in &f.checks {
                out.push(TLine::Spans(Line::from(vec![
                    Span::raw("  "),
                    bucket_span(c.bucket()),
                    Span::raw(c.title()),
                ])));
            }
        } else {
            // the list already carries the checks; the detailed answer is on its way
            for c in pr.status_check_rollup.iter().take(30) {
                out.push(TLine::Spans(Line::from(vec![
                    Span::raw("  "),
                    bucket_span(c.bucket()),
                    Span::raw(c.title()),
                ])));
            }
        }
    }

    let Some(f) = full else {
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
    let d = &f.detail;

    if !d.reviews.is_empty() {
        section(&mut out, "Reviews");
        for r in &d.reviews {
            let color = match r.state.as_str() {
                "APPROVED" => theme::OK,
                "CHANGES_REQUESTED" => theme::ERR,
                _ => theme::MUTED,
            };
            out.push(TLine::Spans(Line::from(vec![
                Span::styled(format!("  {} ", r.author.login), theme::bold()),
                Span::styled(
                    r.state.to_lowercase().replace('_', " "),
                    Style::new().fg(color),
                ),
                Span::styled(format!("  {} ago", ago(&r.submitted_at)), theme::muted()),
            ])));
            if !r.body.trim().is_empty() {
                out.push(TLine::text(format!("    {}", r.body.trim())));
            }
        }
    }

    if !d.files.is_empty() {
        section(&mut out, &format!("Files ({})", d.files.len()));
        for file in d.files.iter().take(40) {
            out.push(TLine::Spans(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("+{:<4}", file.additions),
                    Style::new().fg(theme::OK),
                ),
                Span::styled(
                    format!("−{:<4}", file.deletions),
                    Style::new().fg(theme::ERR),
                ),
                Span::raw(file.path.clone()),
            ])));
        }
        if d.files.len() > 40 {
            out.push(TLine::muted(format!("  … and {} more", d.files.len() - 40)));
        }
    }

    section(&mut out, "Description");
    let body = strip_html_comments(&d.body);
    if body.trim().is_empty() {
        out.push(TLine::muted("No description provided."));
    } else {
        out.push(TLine::text(body.trim().to_string()));
    }

    if !d.comments.is_empty() {
        section(&mut out, &format!("Comments ({})", d.comments.len()));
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

fn rebuild_text(st: &mut State, pr: &Pr, top: bool) {
    let lines = overview(pr, st.detail.as_ref(), st.detail_error.as_deref());
    st.text.set(lines, top);
}

// -------------------------------------------------------------------------- keys

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let st = &mut app.github.pulls;
    if st.focus == Focus::Detail {
        let used = if st.show_diff {
            diff_key(app, key)
        } else {
            scroll_keys(&mut st.text, key)
        };
        if used {
            return true;
        }
        let st = &mut app.github.pulls;
        match key.code {
            KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => {
                st.focus = Focus::List;
                return true;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                st.show_diff = !st.show_diff;
                return true;
            }
            _ => {}
        }
    } else {
        let len = st.list.items.len();
        if !ctrl && nav(&mut st.list.selected, len, key) {
            return true;
        }
        match key.code {
            KeyCode::Tab | KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
                if len > 0 {
                    st.focus = Focus::Detail;
                }
                return true;
            }
            _ => {}
        }
    }
    if ctrl {
        return false;
    }
    action_key(app, key)
}

fn diff_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let diff = &mut app.github.pulls.diff;
    match key.code {
        KeyCode::PageDown => diff.page(1),
        KeyCode::PageUp => diff.page(-1),
        KeyCode::Char('d') if ctrl => diff.half_page(1),
        KeyCode::Char('u') if ctrl => diff.half_page(-1),
        _ if ctrl => return false,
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

/// Change the filter and fetch the list again.
fn apply_query(app: &mut App, change: impl FnOnce(&mut PrQuery)) {
    let st = &mut app.github.pulls;
    change(&mut st.query);
    st.query.more = 0;
    st.list.expire();
    st.list.selected = 0;
    st.shown = None;
}

fn action_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('s') => {
            apply_query(app, |q| q.state = q.state.next());
            let label = app.github.pulls.query.state.flag();
            app.flash_info(format!("Showing {label} pull requests"));
            return true;
        }
        KeyCode::Char('a') => {
            apply_query(app, |q| q.scope = q.scope.next());
            let label = app.github.pulls.query.scope.label();
            app.flash_info(format!("Showing pull requests of: {label}"));
            return true;
        }
        KeyCode::Char('/') => {
            let initial = app.github.pulls.query.search.clone();
            app.popup = Some(Popup::Input(
                InputPopup::new(
                    "Search pull requests",
                    "GitHub search words, e.g. `fix label:bug`. Empty shows everything.",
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
            new_pr(app);
            return true;
        }
        KeyCode::Char('d') => {
            let st = &mut app.github.pulls;
            if !st.list.items.is_empty() {
                st.show_diff = true;
                st.focus = Focus::Detail;
            }
            return true;
        }
        _ => {}
    }
    let Some(pr) = current(app) else {
        return false;
    };
    let n = pr.number.to_string();
    match key.code {
        KeyCode::Char('c') => app.exec(Action::Gh(GhCmd::new(
            format!("Checked out pull request #{n}"),
            &["pr", "checkout", &n],
        ))),
        KeyCode::Char('m') => merge_menu(app, pr),
        KeyCode::Char('v') => review_menu(app, pr),
        KeyCode::Char('C') => comment(app, &pr),
        KeyCode::Char('e') => edit_menu(app, pr),
        KeyCode::Char('x') => close_or_reopen(app, &pr),
        KeyCode::Char('R') => ready(app, &pr),
        KeyCode::Char('u') => app.exec(Action::Gh(GhCmd::new(
            format!("Updated the branch of #{n}"),
            &["pr", "update-branch", &n],
        ))),
        KeyCode::Char('o') => app.exec(Action::Gh(
            GhCmd::new("Opened in the browser", &["pr", "view", &n, "--web"]).url(pr.url.clone()),
        )),
        KeyCode::Char('y') => {
            copy_to_clipboard(&pr.url);
            app.flash_ok("Copied the link to the pull request");
        }
        _ => return false,
    }
    true
}

fn gh_action(label: String, args: &[&str]) -> Action {
    Action::Gh(GhCmd::new(label, args))
}

/// A popup for a multi-line text that is then sent to `gh` on stdin.
fn body_for(
    app: &mut App,
    title: String,
    hint: &str,
    initial: &str,
    allow_empty: bool,
    make: impl Fn(String) -> Action + 'static,
) {
    let mut p = BodyPopup::new(title, hint, initial, make);
    if allow_empty {
        p = p.allow_empty();
    }
    app.popup = Some(Popup::Body(p));
}

fn comment(app: &mut App, pr: &Pr) {
    let n = pr.number.to_string();
    body_for(
        app,
        format!("Comment on #{n}"),
        "Markdown is fine.",
        "",
        false,
        move |text| {
            Action::Gh(
                GhCmd::new(
                    format!("Commented on #{n}"),
                    &["pr", "comment", &n, "--body-file", "-"],
                )
                .stdin(text),
            )
        },
    );
}

fn review_menu(app: &mut App, pr: Pr) {
    if !pr.is_open() {
        app.flash_info(format!("#{} is not open", pr.number));
        return;
    }
    let n = pr.number.to_string();
    let with_text = |verb: &'static str, flag: &'static str, done: &'static str| {
        let n = n.clone();
        Action::Custom(Box::new(move |app: &mut App| {
            let n2 = n.clone();
            body_for(
                app,
                format!("{verb} on #{n}"),
                "Your review message.",
                "",
                false,
                move |text| {
                    Action::Gh(
                        GhCmd::new(
                            format!("{done} #{n2}"),
                            &["pr", "review", &n2, flag, "--body-file", "-"],
                        )
                        .stdin(text),
                    )
                },
            );
        }))
    };
    app.popup = Some(Popup::Menu(MenuPopup::new(
        format!("Review #{n}"),
        vec![
            (
                "Approve".into(),
                gh_action(format!("Approved #{n}"), &["pr", "review", &n, "--approve"]),
            ),
            (
                "Request changes…".into(),
                with_text(
                    "Request changes",
                    "--request-changes",
                    "Requested changes on",
                ),
            ),
            (
                "Comment only…".into(),
                with_text("Review comment", "--comment", "Reviewed"),
            ),
        ],
    )));
}

fn merge_menu(app: &mut App, pr: Pr) {
    let n = pr.number;
    if !pr.is_open() {
        app.flash_info(format!("#{n} is not open"));
        return;
    }
    if pr.is_draft {
        app.flash_err(format!(
            "#{n} is a draft: mark it ready for review first (R)"
        ));
        return;
    }
    if pr.mergeable == "CONFLICTING" {
        app.flash_err(format!(
            "#{n} has conflicts with {}: check it out (c), merge {} here and push",
            pr.base_ref_name, pr.base_ref_name
        ));
        return;
    }
    let Some(info) = repo_info(app) else { return };
    if !info.can_write() {
        app.flash_err("You need write access to this repository to merge");
        return;
    }
    // only merge what was looked at: a push in the meantime makes GitHub refuse
    let head = app
        .github
        .pulls
        .detail
        .as_ref()
        .map(|d| d.detail.head_ref_oid.clone())
        .filter(|h| !h.is_empty());
    let mut methods: Vec<(&str, &str)> = Vec::new();
    if info.squash_allowed {
        methods.push(("--squash", "Squash and merge"));
    }
    if info.merge_allowed {
        methods.push(("--merge", "Create a merge commit"));
    }
    if info.rebase_allowed {
        methods.push(("--rebase", "Rebase and merge"));
    }
    if methods.is_empty() {
        methods.push(("--merge", "Merge"));
    }
    let mut items = Vec::new();
    for (flag, label) in methods {
        for delete in [false, true] {
            let (head, title) = (head.clone(), pr.title.clone());
            let text = if delete {
                format!("{label}, then delete the branch")
            } else {
                label.to_string()
            };
            let action = Action::Custom(Box::new(move |app: &mut App| {
                let ns = n.to_string();
                let mut cmd = GhCmd::new(
                    format!("Merged pull request #{n}"),
                    &["pr", "merge", &ns, flag],
                );
                if delete {
                    cmd = cmd.arg("--delete-branch");
                }
                if let Some(h) = head {
                    cmd = cmd.arg("--match-head-commit").arg(h);
                }
                app.popup = Some(Popup::Confirm(
                    ConfirmPopup::new(
                        format!("Merge #{n}"),
                        format!(
                            "{title}\n\n{}{}?",
                            flag.trim_start_matches("--"),
                            if delete { " and delete the branch" } else { "" }
                        ),
                        Action::Gh(cmd),
                    )
                    .danger(),
                ));
            }));
            items.push((text, action));
        }
    }
    app.popup = Some(Popup::Menu(MenuPopup::new(format!("Merge #{n}"), items)));
}

fn edit_menu(app: &mut App, pr: Pr) {
    let n = pr.number.to_string();
    let body = app
        .github
        .pulls
        .detail
        .as_ref()
        .map(|d| d.detail.body.clone())
        .unwrap_or_default();
    let (n1, t1) = (n.clone(), pr.title.clone());
    let (n2, n3, n4, n5) = (n.clone(), n.clone(), n.clone(), n.clone());
    let input = |title: &'static str,
                 hint: &'static str,
                 initial: String,
                 make: Box<dyn Fn(String) -> Action>| {
        Action::Custom(Box::new(move |app: &mut App| {
            app.popup = Some(Popup::Input(InputPopup::new(title, hint, &initial, make)));
        }))
    };
    let items = vec![
        (
            "Edit the title".to_string(),
            input(
                "Pull request title",
                "The new title",
                t1,
                Box::new(move |t| {
                    gh_action(
                        format!("Renamed #{n1}"),
                        &["pr", "edit", &n1, "--title", &t],
                    )
                }),
            ),
        ),
        (
            "Edit the description…".to_string(),
            Action::Custom(Box::new(move |app: &mut App| {
                let n = n2.clone();
                body_for(
                    app,
                    format!("Description of #{n}"),
                    "Ctrl+S saves.",
                    &body,
                    true,
                    move |text| {
                        Action::Gh(
                            GhCmd::new(
                                format!("Updated the description of #{n}"),
                                &["pr", "edit", &n, "--body-file", "-"],
                            )
                            .stdin(text),
                        )
                    },
                );
            })),
        ),
        (
            "Add a label".to_string(),
            input(
                "Add a label",
                "Name of an existing label",
                String::new(),
                Box::new(move |l| {
                    gh_action(
                        format!("Added label '{l}'"),
                        &["pr", "edit", &n3, "--add-label", &l],
                    )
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
                    gh_action(
                        format!("Removed label '{l}'"),
                        &["pr", "edit", &n4, "--remove-label", &l],
                    )
                }),
            ),
        ),
        (
            "Request a review from…".to_string(),
            input(
                "Request a review",
                "GitHub user name (or org/team)",
                String::new(),
                Box::new(move |u| {
                    gh_action(
                        format!("Requested a review from {u}"),
                        &["pr", "edit", &n5, "--add-reviewer", &u],
                    )
                }),
            ),
        ),
    ];
    app.popup = Some(Popup::Menu(MenuPopup::new(format!("Edit #{n}"), items)));
}

fn close_or_reopen(app: &mut App, pr: &Pr) {
    let n = pr.number.to_string();
    match pr.state.as_str() {
        "OPEN" => {
            app.popup = Some(Popup::Confirm(
                ConfirmPopup::new(
                    format!("Close #{n}"),
                    format!(
                        "{}\n\nClose this pull request without merging it?",
                        pr.title
                    ),
                    gh_action(format!("Closed #{n}"), &["pr", "close", &n]),
                )
                .danger(),
            ));
        }
        "CLOSED" => app.exec(gh_action(format!("Reopened #{n}"), &["pr", "reopen", &n])),
        _ => app.flash_info("A merged pull request cannot be reopened"),
    }
}

fn ready(app: &mut App, pr: &Pr) {
    let n = pr.number.to_string();
    if !pr.is_open() {
        app.flash_info(format!("#{n} is not open"));
    } else if pr.is_draft {
        app.exec(gh_action(
            format!("#{n} is ready for review"),
            &["pr", "ready", &n],
        ));
    } else {
        app.popup = Some(Popup::Confirm(ConfirmPopup::new(
            format!("Convert #{n} to a draft"),
            "Turn this pull request back into a draft? Reviewers are not notified, but it can no longer be merged.",
            gh_action(
                format!("#{n} is a draft again"),
                &["pr", "ready", &n, "--undo"],
            ),
        )));
    }
}

/// The git step that has to come before a pull request can be opened: pushing the branch.
fn push_step(app: &App, branch: &str) -> Result<Option<Step>, String> {
    let b = &app.status.branch;
    if b.upstream.is_none() {
        let remote = app
            .remotes
            .iter()
            .find(|r| *r == "origin")
            .or(app.remotes.first())
            .ok_or("This repository has no remotes")?;
        return Ok(Some(Step::Git(
            GitCmd::new(
                format!("Pushed '{branch}' and set upstream to {remote}/{branch}"),
                &["push", "-u", remote, "HEAD"],
            )
            .net(),
        )));
    }
    if b.ahead > 0 {
        return Ok(Some(Step::Git(
            GitCmd::new(format!("Pushed '{branch}'"), &["push"]).net(),
        )));
    }
    Ok(None)
}

fn with_push(push: Option<Step>, create: GhCmd) -> Action {
    match push {
        Some(p) => Action::Steps(vec![p, Step::Gh(create)]),
        None => Action::Gh(create),
    }
}

fn new_pr(app: &mut App) {
    let Some(branch) = app.status.branch.head.clone() else {
        app.flash_err("HEAD is detached - switch to a branch to open a pull request");
        return;
    };
    let Some(info) = repo_info(app) else { return };
    if branch == info.default_branch {
        app.flash_err(format!(
            "You are on '{branch}', the default branch: switch to a feature branch first"
        ));
        return;
    }
    if app
        .github
        .pulls
        .list
        .items
        .iter()
        .any(|p| p.is_open() && p.head_ref_name == branch)
    {
        app.flash_info(format!("'{branch}' already has an open pull request"));
        return;
    }
    let push = match push_step(app, &branch) {
        Ok(p) => p,
        Err(e) => {
            app.flash_err(e);
            return;
        }
    };
    let pushes = push.is_some();
    let created = "Created the pull request";
    let (p1, p2, p3) = (push.clone(), push.clone(), push);
    let subject = app
        .git
        .last_commit_message()
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    let items = vec![
        (
            "Fill title and description from the commits".to_string(),
            with_push(p1, GhCmd::new(created, &["pr", "create", "--fill"])),
        ),
        (
            "Same, as a draft".to_string(),
            with_push(
                p2,
                GhCmd::new(created, &["pr", "create", "--fill", "--draft"]),
            ),
        ),
        (
            "Write the title and description…".to_string(),
            Action::Custom(Box::new(move |app: &mut App| {
                app.popup = Some(Popup::Input(InputPopup::new(
                    "Pull request title",
                    "One line that says what this changes",
                    &subject,
                    move |title| {
                        let push = p3.clone();
                        Action::Custom(Box::new(move |app: &mut App| {
                            body_for(
                                app,
                                format!("Describe: {title}"),
                                "Optional. Ctrl+S creates the pull request.",
                                "",
                                true,
                                move |body| {
                                    with_push(
                                        push.clone(),
                                        GhCmd::new(
                                            created,
                                            &[
                                                "pr",
                                                "create",
                                                "--title",
                                                &title,
                                                "--body-file",
                                                "-",
                                            ],
                                        )
                                        .stdin(body),
                                    )
                                },
                            );
                        }))
                    },
                )));
            })),
        ),
        (
            "Open the form in the browser".to_string(),
            Action::Gh(GhCmd::new("Opened the browser", &["pr", "create", "--web"])),
        ),
    ];
    let heading = if pushes {
        format!("New pull request from '{branch}' (pushes it first)")
    } else {
        format!("New pull request from '{branch}'")
    };
    app.popup = Some(Popup::Menu(MenuPopup::new(heading, items)));
}

// ---------------------------------------------------------------------- drawing

fn state_glyph(pr: &Pr) -> (&'static str, Color) {
    match (pr.state.as_str(), pr.is_draft) {
        ("OPEN", true) => ("◌", theme::MUTED),
        ("OPEN", false) => ("●", theme::OK),
        ("MERGED", _) => ("◆", Color::Magenta),
        ("CLOSED", _) => ("✕", theme::ERR),
        _ => ("?", theme::MUTED),
    }
}

fn row(pr: &Pr, w: usize) -> Vec<Line<'static>> {
    let (glyph, color) = state_glyph(pr);
    let num = format!("#{} ", pr.number);
    let first = Line::from(vec![
        Span::styled(format!(" {glyph} "), Style::new().fg(color)),
        Span::styled(num.clone(), theme::muted()),
        Span::raw(clip(&pr.title, w.saturating_sub(4 + num.chars().count()))),
    ]);

    let mut marks: Vec<Span<'static>> = Vec::new();
    let c = CheckCounts::of(&pr.status_check_rollup);
    if c.fail > 0 {
        marks.push(Span::styled(" ✗", Style::new().fg(theme::ERR)));
    } else if c.pending > 0 {
        marks.push(Span::styled(" ●", Style::new().fg(theme::WARN)));
    } else if c.pass > 0 {
        marks.push(Span::styled(" ✓", Style::new().fg(theme::OK)));
    }
    if let Some((_, color)) = review_label(&pr.review_decision) {
        let glyph = match pr.review_decision.as_str() {
            "APPROVED" => " ✔",
            "CHANGES_REQUESTED" => " ✎",
            _ => " ◔",
        };
        marks.push(Span::styled(glyph, Style::new().fg(color)));
    }
    let marks_w: usize = marks.iter().map(|m| m.width()).sum();
    let who = if pr.author.login.is_empty() {
        "?"
    } else {
        &pr.author.login
    };
    let meta = format!(
        "{who} · {} → {} · {}",
        pr.head_ref_name,
        pr.base_ref_name,
        ago(&pr.updated_at)
    );
    let mut spans = vec![
        Span::raw("   "),
        Span::styled(clip(&meta, w.saturating_sub(3 + marks_w)), theme::muted()),
    ];
    spans.extend(marks);
    vec![first, Line::from(spans)]
}

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let default = (area.width * 40 / 100).clamp(30.min(area.width), 80);
    let saved = app.settings.splits.get(Divider::Github);
    let w = panes::columns(&mut app.hits, Divider::Github, area, saved, default);
    let [left, right] =
        Layout::horizontal([Constraint::Length(w), Constraint::Min(10)]).areas(area);

    let focused = app.github.pulls.focus == Focus::List;
    let loading = super::busy(app);
    let q = &app.github.pulls.query;
    let mut name = format!("Pull requests · {}", q.state.flag());
    if q.scope != PrScope::Everyone {
        name.push_str(&format!(" · {}", q.scope.label()));
    }
    if !q.search.is_empty() {
        name.push_str(&format!(" · “{}”", q.search));
    }
    let title_line = list_title(
        &name,
        &app.github.pulls.list,
        loading,
        focused,
        app.frame,
        app.github.pulls.query.limit(),
    );
    let empty = match app.github.pulls.query.state {
        PrState::Open => "No open pull requests. Press n to open one, s for other states.",
        _ => "Nothing matches. Press s or a to change the filter.",
    };
    draw_listing(
        f,
        &mut app.hits,
        left,
        title_line,
        focused,
        &mut app.github.pulls.list,
        loading,
        2,
        empty,
        row,
    );

    let detail_focus = app.github.pulls.focus == Focus::Detail;
    let current = current(app);
    if app.github.pulls.show_diff {
        let ttl = match &current {
            Some(pr) => {
                let (a, d) = app.github.pulls.diff.diff.stats();
                Line::from(vec![
                    Span::styled(format!(" #{} diff ", pr.number), theme::bold()),
                    Span::styled(format!("+{a} "), Style::new().fg(theme::OK)),
                    Span::styled(format!("−{d} "), Style::new().fg(theme::ERR)),
                    Span::styled("· Tab overview ", theme::muted()),
                ])
            }
            None => title("Diff", detail_focus),
        };
        let opts = app.view_opts();
        let slot = DiffSlot {
            hits: &mut app.hits,
            pane: Pane::GhDiff,
        };
        diffview::render(
            f,
            slot,
            right,
            &mut app.github.pulls.diff,
            ttl,
            detail_focus,
            opts,
        );
    } else {
        let ttl = match &current {
            Some(pr) => title(format!("Pull request #{}", pr.number), detail_focus),
            None => title("Pull request", detail_focus),
        };
        text::render(
            f,
            &mut app.hits,
            Pane::GhText,
            right,
            &mut app.github.pulls.text,
            ttl,
            detail_focus,
        );
    }
}
