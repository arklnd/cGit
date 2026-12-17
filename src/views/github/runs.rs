//! GitHub Actions: workflow runs on the left; their jobs and steps, or the log, on the right.

use std::time::Instant;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::pipeline;
use super::text::{self, TLine, TextView};
use super::{
    ACTIVE_REFRESH, DEBOUNCE, Listing, REFRESH_AFTER, bucket_style, clip, copy_to_clipboard,
    draw_listing, list_title, nav, next_page, request, scroll_keys,
};
use crate::action::{Action, GhCmd};
use crate::app::App;
use crate::cache::Lru;
use crate::gh::model::now_secs;
use crate::gh::model::status_bucket;
use crate::gh::query::{Paged, RunQuery, RunScope, RunStatus};
use crate::gh::{Bucket, Run, RunDetail, Workflow, ago};
use crate::hits::Pane;
use crate::jobs::GhData;
use crate::panes::{self, Divider};
use crate::popup::{ConfirmPopup, MenuPopup, Popup};
use crate::theme;
use crate::views::title;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Focus {
    #[default]
    List,
    Detail,
}

/// What the right pane shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Jobs,
    Log,
}

#[derive(Default)]
pub struct State {
    pub list: Listing<Run>,
    pub query: RunQuery,
    pub focus: Focus,
    pub mode: Mode,
    pub text: TextView,
    pub detail: Option<RunDetail>,
    pub detail_error: Option<String>,
    /// When the jobs of an unfinished run were last fetched.
    detail_at: Option<Instant>,
    shown: Option<String>,
    details: Lru<String, RunDetail, 16>,
    logs: Lru<String, String, 6>,
    log_key: Option<String>,
    want: Option<(String, Instant)>,
    want_log: Option<(String, Instant)>,
}

impl State {
    pub fn expire(&mut self) {
        self.list.expire();
        self.details.clear();
        self.logs.clear();
        self.shown = None;
        self.log_key = None;
        self.want = None;
        self.want_log = None;
        self.detail_at = None;
    }
}

fn current(app: &App) -> Option<Run> {
    app.github.runs.list.current().cloned()
}

/// Runs that are still going are looked at again soon, finished ones rarely.
fn list_ttl(st: &State) -> std::time::Duration {
    if st.list.items.iter().any(|r| r.is_active()) {
        ACTIVE_REFRESH
    } else {
        REFRESH_AFTER
    }
}

pub(super) fn ensure_list(app: &mut App) {
    // "this branch" follows the branch that is checked out
    let branch = app.status.branch.head.clone().unwrap_or_default();
    if app.github.runs.query.branch != branch {
        app.github.runs.query.branch = branch;
    }
    let st = &mut app.github.runs;
    next_page(&mut st.query, &st.list);
    let q = app.github.runs.query.clone();
    let key = q.key();
    let ttl = list_ttl(&app.github.runs);
    if app.github.runs.list.stale(&key, ttl) {
        request(app, key, move |gh| Ok(GhData::Runs(gh.run_list(&q)?)));
    }
}

pub fn sync(app: &mut App) {
    ensure_list(app);
    let st = &mut app.github.runs;
    let Some(run) = st.list.current().cloned() else {
        st.shown = None;
        st.detail = None;
        let msg = if st.list.loaded.is_some() {
            "No workflow runs match"
        } else {
            "Loading…"
        };
        st.text.set_message(msg);
        return;
    };
    let key = run.version();
    if st.shown.as_deref() != Some(key.as_str()) {
        st.shown = Some(key.clone());
        st.detail = st.details.get(&key).cloned();
        st.detail_error = None;
        st.detail_at = st.detail.as_ref().map(|_| Instant::now());
        st.want = None;
        st.want_log = None;
        st.log_key = None;
        if st.mode == Mode::Log {
            st.mode = Mode::Jobs;
        }
        rebuild_text(st, &run, true);
        if st.detail.is_none() {
            st.want = Some((key.clone(), Instant::now()));
        }
    }
    if st.mode == Mode::Log && st.log_key.as_deref() != Some(key.as_str()) {
        st.log_key = Some(key.clone());
        if let Some(t) = st.logs.get(&key).cloned() {
            show_log(&mut st.text, &t);
        } else {
            st.text.set_message("Loading the log…");
            st.want_log = Some((key, Instant::now()));
        }
    }
    if !app.jobs.enabled {
        spawn_wanted(app, false);
    }
}

fn spawn_wanted(app: &mut App, debounce: bool) {
    let Some(run) = current(app) else { return };
    let key = run.version();
    let ready = |since: Instant| !debounce || since.elapsed() >= DEBOUNCE;
    let id = run.database_id;
    if let Some((k, since)) = app.github.runs.want.clone()
        && k == key
        && ready(since)
    {
        app.github.runs.want = None;
        request(app, format!("run:{key}"), move |gh| {
            Ok(GhData::RunDetail(Box::new(gh.run_detail(id)?)))
        });
    }
    if let Some((k, since)) = app.github.runs.want_log.clone()
        && k == key
        && ready(since)
    {
        app.github.runs.want_log = None;
        request(app, format!("runlog:{key}"), move |gh| {
            Ok(GhData::RunLog(gh.run_log(id)?))
        });
    }
}

pub fn poll(app: &mut App) {
    ensure_list(app);
    // the jobs of a run that is still going change while we look
    if let Some(run) = current(app) {
        let st = &mut app.github.runs;
        let old = st.detail_at.is_none_or(|at| at.elapsed() >= ACTIVE_REFRESH);
        if run.is_active() && st.mode == Mode::Jobs && st.detail.is_some() && old {
            st.detail_at = Some(Instant::now());
            let id = run.database_id;
            let key = run.version();
            request(app, format!("run:{key}"), move |gh| {
                Ok(GhData::RunDetail(Box::new(gh.run_detail(id)?)))
            });
        }
    }
    spawn_wanted(app, true);
}

pub fn on_list(app: &mut App, key: String, rows: Vec<Run>) {
    let st = &mut app.github.runs;
    if key != st.query.key() {
        return;
    }
    st.list.set(key, rows, |r| r.database_id.to_string());
}

pub fn on_detail(app: &mut App, key: &str, detail: RunDetail) {
    let Some(version) = key.strip_prefix("run:") else {
        return;
    };
    let st = &mut app.github.runs;
    // only finished runs are worth keeping: an unfinished one changes by the second
    if st.list.current().is_some_and(|r| !r.is_active()) {
        st.details.insert(version.to_string(), detail.clone());
    }
    if st.shown.as_deref() == Some(version) {
        st.detail = Some(detail);
        st.detail_error = None;
        st.detail_at = Some(Instant::now());
        if st.mode == Mode::Jobs
            && let Some(run) = st.list.current().cloned()
        {
            rebuild_text(st, &run, false);
        }
    }
}

pub fn on_log(app: &mut App, key: &str, log: String) {
    let Some(version) = key.strip_prefix("runlog:") else {
        return;
    };
    let st = &mut app.github.runs;
    if st.list.current().is_some_and(|r| !r.is_active()) {
        st.logs.insert(version.to_string(), log.clone());
    }
    if st.mode == Mode::Log && st.log_key.as_deref() == Some(version) {
        show_log(&mut st.text, &log);
    }
}

pub fn on_error(app: &mut App, key: &str, message: String) {
    if key.starts_with("workflows") {
        app.flash_err(format!("Could not list the workflows: {message}"));
        return;
    }
    let st = &mut app.github.runs;
    if key.starts_with("runs:") {
        if key == st.query.key() {
            st.list.fail(key.to_string(), message);
        }
    } else if let Some(v) = key.strip_prefix("runlog:") {
        if st.log_key.as_deref() == Some(v) {
            st.text.set_message(message);
        }
    } else if let Some(v) = key.strip_prefix("run:")
        && st.shown.as_deref() == Some(v)
    {
        st.detail_error = Some(message);
        if let Some(run) = st.list.current().cloned() {
            rebuild_text(st, &run, false);
        }
    }
}

/// Offer the workflows that can be started by hand.
pub fn on_workflows(app: &mut App, workflows: Vec<Workflow>) {
    if workflows.is_empty() {
        app.flash_info("This repository has no workflows");
        return;
    }
    let branch = app
        .status
        .branch
        .head
        .clone()
        .or_else(|| app.gh.avail.ready().map(|i| i.default_branch.clone()))
        .unwrap_or_default();
    let items = workflows
        .into_iter()
        .map(|w| {
            let id = w.id.to_string();
            let action = Action::Gh(GhCmd::new(
                format!("Started '{}' on {branch}", w.name),
                &["workflow", "run", &id, "--ref", &branch],
            ));
            (w.name, action)
        })
        .collect();
    app.popup = Some(Popup::Menu(MenuPopup::new(
        format!("Run a workflow on '{branch}'"),
        items,
    )));
}

// ---------------------------------------------------------------------- content

fn glyph(b: Bucket) -> Span<'static> {
    let (g, color) = bucket_style(b);
    Span::styled(format!("{g} "), Style::new().fg(color))
}

fn conclusion_text(run: &Run) -> String {
    if run.is_active() {
        run.status.replace('_', " ")
    } else if run.conclusion.is_empty() {
        "finished".to_string()
    } else {
        run.conclusion.replace('_', " ")
    }
}

fn jobs_text(run: &Run, detail: Option<&RunDetail>, error: Option<&str>) -> Vec<TLine> {
    let mut out = vec![TLine::Text(run.display_title.clone(), theme::bold())];
    let (g, color) = bucket_style(run.bucket());
    out.push(TLine::Spans(Line::from(vec![Span::styled(
        format!(" {g} {} ", conclusion_text(run)),
        Style::new()
            .fg(Color::Black)
            .bg(color)
            .add_modifier(Modifier::BOLD),
    )])));
    let attempt = if run.attempt > 1 {
        format!(" · attempt {}", run.attempt)
    } else {
        String::new()
    };
    out.push(TLine::muted(format!(
        "{} · {} · {} · {} ago{attempt}",
        run.workflow_name,
        run.head_branch,
        run.event,
        ago(&run.created_at)
    )));
    out.push(TLine::Blank);
    let Some(d) = detail else {
        match error {
            Some(e) => out.push(TLine::Text(
                format!("Could not load the jobs: {e}"),
                Style::new().fg(theme::ERR),
            )),
            None => out.push(TLine::muted("Loading the jobs…")),
        }
        return out;
    };
    let mut heading = vec![Span::styled(
        format!("Jobs ({})", d.jobs.len()),
        Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
    )];
    match pipeline::lines(&d.jobs, now_secs()) {
        Some((graph, inferred)) => {
            if inferred {
                heading.push(Span::styled(
                    "  what follows what is worked out from the start and finish times",
                    theme::muted(),
                ));
            }
            out.push(TLine::Spans(Line::from(heading)));
            out.extend(graph);
        }
        None => {
            // too many parallel jobs for lanes: a plain list
            out.push(TLine::Spans(Line::from(heading)));
            for job in &d.jobs {
                out.push(TLine::Spans(Line::from(vec![
                    Span::raw("  "),
                    glyph(status_bucket(&job.status, &job.conclusion)),
                    Span::styled(job.name.clone(), theme::bold()),
                ])));
                for step in &job.steps {
                    out.push(TLine::Spans(Line::from(vec![
                        Span::raw("      "),
                        glyph(status_bucket(&step.status, &step.conclusion)),
                        Span::raw(step.name.clone()),
                    ])));
                }
            }
        }
    }
    out
}

fn rebuild_text(st: &mut State, run: &Run, top: bool) {
    let lines = jobs_text(run, st.detail.as_ref(), st.detail_error.as_deref());
    st.text.set(lines, top);
}

/// The lines of a job log, with GitHub's markers coloured.
fn show_log(view: &mut TextView, log: &str) {
    if log.trim().is_empty() {
        view.set_message("The log is empty (it may have expired)");
        return;
    }
    let mut lines = Vec::new();
    let mut at: Option<(&str, &str)> = None;
    for l in log.lines() {
        let (head, text) = split_log_line(l);
        if let Some(h) = head
            && at != Some(h)
        {
            if at.is_some() {
                lines.push(TLine::Blank);
            }
            let name = if h.1.is_empty() {
                h.0.to_string()
            } else {
                format!("{} › {}", h.0, h.1)
            };
            lines.push(TLine::Spans(Line::styled(
                name,
                Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
            )));
            at = Some(h);
        }
        let style = if text.contains("##[error]") || text.contains("Error:") {
            Style::new().fg(theme::ERR)
        } else if text.contains("##[warning]") {
            Style::new().fg(theme::WARN)
        } else if text.contains("##[group]") {
            Style::new().fg(theme::MUTED)
        } else {
            Style::new()
        };
        lines.push(TLine::Spans(Line::styled(text.replace('\t', "  "), style)));
    }
    view.set(lines, true);
    view.jump_to_end();
}

/// `gh run view --log` prints `job<TAB>step<TAB>timestamp text`: pick the job and the step
/// out, and drop the timestamp (the log would be mostly prefix otherwise).
fn split_log_line(line: &str) -> (Option<(&str, &str)>, &str) {
    let mut parts = line.splitn(3, '\t');
    let (Some(job), Some(step), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
        return (None, line);
    };
    let text = match rest.split_once(' ') {
        Some((stamp, text)) if stamp.len() >= 20 && stamp.contains('T') && stamp.ends_with('Z') => {
            text
        }
        _ => rest,
    };
    let step = if step == "UNKNOWN STEP" { "" } else { step };
    (Some((job, step)), text)
}

// -------------------------------------------------------------------------- keys

fn apply_query(app: &mut App, change: impl FnOnce(&mut RunQuery)) {
    let st = &mut app.github.runs;
    change(&mut st.query);
    st.query.more = 0;
    st.list.expire();
    st.list.selected = 0;
    st.shown = None;
}

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let st = &mut app.github.runs;
    if st.focus == Focus::Detail {
        if scroll_keys(&mut st.text, key) {
            return true;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => {
                if st.mode == Mode::Log {
                    st.mode = Mode::Jobs;
                    st.log_key = None;
                    if let Some(run) = st.list.current().cloned() {
                        rebuild_text(st, &run, true);
                    }
                } else {
                    st.focus = Focus::List;
                }
                return true;
            }
            KeyCode::Tab => {
                st.focus = Focus::List;
                return true;
            }
            _ => {}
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
            apply_query(app, |q| q.status = q.status.next());
            let label = app.github.runs.query.status.label();
            app.flash_info(format!("Showing runs: {label}"));
            return true;
        }
        KeyCode::Char('a') => {
            apply_query(app, |q| q.scope = q.scope.next());
            let label = app.github.runs.query.scope.label();
            app.flash_info(format!("Showing runs of: {label}"));
            return true;
        }
        KeyCode::Char('W') => {
            request(app, "workflows:".to_string(), |gh| {
                Ok(GhData::Workflows(gh.workflows()?))
            });
            return true;
        }
        _ => {}
    }
    let Some(run) = current(app) else {
        return false;
    };
    let id = run.database_id.to_string();
    match key.code {
        KeyCode::Char('v') => {
            let st = &mut app.github.runs;
            st.mode = Mode::Log;
            st.focus = Focus::Detail;
            st.log_key = None;
        }
        KeyCode::Char('R') => app.exec(Action::Gh(GhCmd::new(
            format!("Re-running '{}'", run.display_title),
            &["run", "rerun", &id],
        ))),
        KeyCode::Char('F') => app.exec(Action::Gh(GhCmd::new(
            format!("Re-running the failed jobs of '{}'", run.display_title),
            &["run", "rerun", &id, "--failed"],
        ))),
        KeyCode::Char('X') => {
            if run.is_active() {
                app.popup = Some(Popup::Confirm(
                    ConfirmPopup::new(
                        "Cancel the run",
                        format!("{}\n\nCancel this workflow run?", run.display_title),
                        Action::Gh(GhCmd::new(
                            format!("Cancelled '{}'", run.display_title),
                            &["run", "cancel", &id],
                        )),
                    )
                    .danger(),
                ));
            } else {
                app.flash_info("This run is not running");
            }
        }
        KeyCode::Char('o') => app.exec(Action::Gh(
            GhCmd::new("Opened in the browser", &["run", "view", &id, "--web"])
                .url(run.url.clone()),
        )),
        KeyCode::Char('y') => {
            copy_to_clipboard(&run.url);
            app.flash_ok("Copied the link to the run");
        }
        _ => return false,
    }
    true
}

// ---------------------------------------------------------------------- drawing

fn row(run: &Run, w: usize) -> Vec<Line<'static>> {
    let first = Line::from(vec![
        Span::raw(" "),
        glyph(run.bucket()),
        Span::raw(clip(&run.display_title, w.saturating_sub(4))),
    ]);
    let meta = format!(
        "{} · {} · {} · {}",
        run.workflow_name,
        run.head_branch,
        run.event,
        ago(&run.created_at)
    );
    vec![
        first,
        Line::from(vec![
            Span::raw("   "),
            Span::styled(clip(&meta, w.saturating_sub(3)), theme::muted()),
        ]),
    ]
}

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let default = (area.width * 42 / 100).clamp(30.min(area.width), 80);
    let saved = app.settings.splits.get(Divider::Github);
    let w = panes::columns(&mut app.hits, Divider::Github, area, saved, default);
    let [left, right] =
        Layout::horizontal([Constraint::Length(w), Constraint::Min(10)]).areas(area);

    let focused = app.github.runs.focus == Focus::List;
    let loading = super::busy(app);
    let q = &app.github.runs.query;
    let mut name = "Workflow runs".to_string();
    if q.scope != RunScope::Everyone {
        name.push_str(&format!(" · {}", q.scope.label()));
    }
    if q.status != RunStatus::Any {
        name.push_str(&format!(" · {}", q.status.label()));
    }
    let title_line = list_title(
        &name,
        &app.github.runs.list,
        loading,
        focused,
        app.frame,
        app.github.runs.query.limit(),
    );
    draw_listing(
        f,
        &mut app.hits,
        left,
        title_line,
        focused,
        &mut app.github.runs.list,
        loading,
        2,
        "No workflow runs. Press s or a to change the filter.",
        row,
    );

    let detail_focus = app.github.runs.focus == Focus::Detail;
    let ttl = match (current(app), app.github.runs.mode) {
        (Some(r), Mode::Log) => title(format!("Log of run {}", r.database_id), detail_focus),
        (Some(r), Mode::Jobs) => title(format!("Run {}", r.database_id), detail_focus),
        (None, _) => title("Run", detail_focus),
    };
    text::render(
        f,
        &mut app.hits,
        Pane::GhText,
        right,
        &mut app.github.runs.text,
        ttl,
        detail_focus,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_lose_their_timestamp_and_name_the_step_once() {
        let line = "Build\tRun tests\t2026-12-16T10:43:27.3842110Z ##[group]cargo test";
        assert_eq!(
            split_log_line(line),
            (Some(("Build", "Run tests")), "##[group]cargo test")
        );
        // a step gh could not name
        let line = "Build\tUNKNOWN STEP\t2026-12-16T10:43:27.3842110Z hello world";
        assert_eq!(split_log_line(line), (Some(("Build", "")), "hello world"));
        // no timestamp, no tabs
        assert_eq!(
            split_log_line("Build\tstep\ttext"),
            (Some(("Build", "step")), "text")
        );
        assert_eq!(split_log_line("plain"), (None, "plain"));

        let mut view = TextView::default();
        show_log(
            &mut view,
            "A\ts1\t2026-12-16T10:43:27.0000000Z one\nA\ts1\t2026-12-16T10:43:28.0000000Z two\nA\ts2\t2026-12-16T10:43:29.0000000Z three\n",
        );
        // two headers, one blank between them and three lines of text
        assert_eq!(view.lines.len(), 6);
    }
}
