//! The GitHub tab: pull requests, issues and workflow runs, through the `gh` command line.
//!
//! Everything here is optional. The tab only exists while `gh` is installed, logged in and the
//! repository has a GitHub remote (`App::github_ready`), and nothing in the git tabs depends on
//! it. GitHub is far away compared to git, so answers are cached, refreshed on a timer while the
//! tab is open, and always fetched on worker threads; the screen never waits for them.

pub mod issues;
pub mod pipeline;
pub mod pulls;
pub mod runs;
pub mod text;

#[cfg(all(test, unix))]
mod tests;

use std::collections::HashSet;
use std::thread;
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph, Wrap};

use crate::app::App;
use crate::gh::query::{Paged, PrQuery};
use crate::gh::{Availability, Bucket, Gh, RepoInfo};
use crate::hits::{Hit, Hits, Pane};
use crate::jobs::{GhData, GhError, GhJob, JobResult};
use crate::listview::{RowList, Scroll, render_rows};
use crate::theme;
use crate::util::{base64, width};
use crate::views::{move_sel, pane_block};

use text::TextView;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn spinner_frame(frame: u64) -> &'static str {
    SPINNER[(frame / 3) as usize % SPINNER.len()]
}

/// How long a list stays fresh while its section is open.
pub const REFRESH_AFTER: Duration = Duration::from_secs(60);
/// Runs that are still going are checked much more often.
pub const ACTIVE_REFRESH: Duration = Duration::from_secs(5);
/// How long the selection must rest before its details are fetched, so holding `j` does not
/// send a request per row.
pub const DEBOUNCE: Duration = Duration::from_millis(70);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Section {
    #[default]
    Pulls,
    Issues,
    Runs,
}

impl Section {
    pub const ALL: [Section; 3] = [Section::Pulls, Section::Issues, Section::Runs];

    pub fn title(self) -> &'static str {
        match self {
            Section::Pulls => "Pull requests",
            Section::Issues => "Issues",
            Section::Runs => "Actions",
        }
    }

    pub fn index(self) -> usize {
        Section::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }
}

#[derive(Default)]
pub struct State {
    pub section: Section,
    /// Bumped when everything is to be asked again; answers from before are dropped.
    pub generation: u64,
    /// Requests that were sent and not answered yet.
    pub inflight: HashSet<String>,
    pub pulls: pulls::State,
    pub issues: issues::State,
    pub runs: runs::State,
    /// A refresh the user asked for is on its way; say when it is done.
    pub refreshing: bool,
}

/// A list fetched from GitHub, with its selection and when it was fetched.
pub struct Listing<T> {
    pub items: Vec<T>,
    pub selected: usize,
    pub scroll: Scroll,
    /// What the items answer (the query) and when they arrived.
    pub loaded: Option<(String, Instant)>,
    pub error: Option<String>,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Listing {
            items: Vec::new(),
            selected: 0,
            scroll: Scroll::default(),
            loaded: None,
            error: None,
        }
    }
}

impl<T> Listing<T> {
    pub fn current(&self) -> Option<&T> {
        self.items.get(self.selected)
    }

    /// Has anything been fetched yet? (A list that is being fetched again still counts.)
    pub fn known(&self) -> bool {
        self.loaded.is_some() || !self.items.is_empty()
    }

    /// Does the list have to be fetched (again) for `key`?
    pub fn stale(&self, key: &str, ttl: Duration) -> bool {
        match &self.loaded {
            Some((k, at)) => k != key || at.elapsed() >= ttl,
            None => true,
        }
    }

    /// Take new items; the selection stays on the same entry when it is still there.
    pub fn set(&mut self, key: String, items: Vec<T>, id: impl Fn(&T) -> String) {
        let keep = self.current().map(&id);
        self.selected = keep
            .and_then(|k| items.iter().position(|i| id(i) == k))
            .unwrap_or(0)
            .min(items.len().saturating_sub(1));
        self.items = items;
        self.loaded = Some((key, Instant::now()));
        self.error = None;
    }

    /// The fetch failed: say so, and try again after the usual wait.
    pub fn fail(&mut self, key: String, message: String) {
        self.error = Some(message);
        self.loaded = Some((key, Instant::now()));
    }

    /// Fetch again at the next opportunity (what is shown stays until the answer is here).
    pub fn expire(&mut self) {
        self.loaded = None;
    }
}

// ------------------------------------------------------------------ requests

/// Ask GitHub for something without waiting: the answer comes back as a job, unless background
/// work is off (unit tests), where it is applied on the spot.
pub fn request(
    app: &mut App,
    key: String,
    work: impl FnOnce(&Gh) -> anyhow::Result<GhData> + Send + 'static,
) {
    let Some(gh) = app.gh_client() else { return };
    if !app.github.inflight.insert(key.clone()) {
        return;
    }
    let generation = app.github.generation;
    let run = move || {
        let data = work(&gh).map_err(|e| GhError {
            auth: crate::gh::auth_required(&e),
            message: e.to_string(),
        });
        GhJob {
            generation,
            key,
            data,
        }
    };
    if app.jobs.enabled {
        let tx = app.jobs.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(JobResult::Gh(run()));
        });
    } else {
        let job = run();
        on_job(app, job);
    }
}

/// Apply the answer of a background request.
pub fn on_job(app: &mut App, job: GhJob) {
    app.github.inflight.remove(&job.key);
    if job.generation != app.github.generation {
        return; // asked before a refresh: the answer is out of date
    }
    apply(app, job);
    finish_refresh(app);
}

fn apply(app: &mut App, job: GhJob) {
    let key = job.key;
    match job.data {
        Err(e) if e.auth => {
            let generation = app.gh.detect_gen;
            app.apply_gh_status(generation, Availability::NotLoggedIn);
        }
        Err(e) => match key.split(':').next().unwrap_or("") {
            "pulls" | "pr" | "prdiff" => pulls::on_error(app, &key, e.message),
            "issues" | "issue" => issues::on_error(app, &key, e.message),
            _ => runs::on_error(app, &key, e.message),
        },
        Ok(GhData::Pulls(rows)) => pulls::on_list(app, key, rows),
        Ok(GhData::PrDetail(d)) => pulls::on_detail(app, &key, *d),
        Ok(GhData::PrDiff(t)) => pulls::on_diff(app, &key, t),
        Ok(GhData::Issues(rows)) => issues::on_list(app, key, rows),
        Ok(GhData::IssueDetail(d)) => issues::on_detail(app, &key, *d),
        Ok(GhData::Runs(rows)) => runs::on_list(app, key, rows),
        Ok(GhData::RunDetail(d)) => runs::on_detail(app, &key, *d),
        Ok(GhData::RunLog(t)) => runs::on_log(app, &key, t),
        Ok(GhData::Workflows(w)) => runs::on_workflows(app, w),
    }
}

/// Ctrl+R / F5: ask GitHub again for the pull requests, the issues and the runs (not just the
/// section on screen) and for what is open in it. Git is left alone.
pub fn refresh(app: &mut App) {
    if !app.github_ready() {
        return;
    }
    invalidate(app);
    pulls::ensure_list(app);
    issues::ensure_list(app);
    runs::ensure_list(app);
    sync(app);
    app.github.refreshing = true;
    if busy(app) {
        app.flash_info("Refreshing GitHub…");
    } else {
        finish_refresh(app);
    }
}

/// Once the last request of a refresh is answered, say how it went.
fn finish_refresh(app: &mut App) {
    if !app.github.refreshing || busy(app) {
        return;
    }
    app.github.refreshing = false;
    let st = &app.github;
    let error = [
        &st.pulls.list.error,
        &st.issues.list.error,
        &st.runs.list.error,
    ]
    .into_iter()
    .flatten()
    .next()
    .cloned();
    match error {
        Some(e) => app.flash_err(format!("Could not refresh GitHub: {e}")),
        None => app.flash_ok("GitHub is up to date"),
    }
}

/// Forget what was cached and ask again (after `r`, or after a change made through `gh`).
pub fn invalidate(app: &mut App) {
    let st = &mut app.github;
    st.generation += 1;
    st.inflight.clear();
    st.pulls.expire();
    st.issues.expire();
    st.runs.expire();
}

/// Start from scratch, e.g. because another repository was opened.
pub fn reset(app: &mut App) {
    let generation = app.github.generation + 1;
    app.github = State::default();
    app.github.generation = generation;
}

/// Is a request on its way, or are results about to be asked for?
pub fn busy(app: &App) -> bool {
    !app.github.inflight.is_empty()
}

pub fn repo_info(app: &App) -> Option<RepoInfo> {
    app.gh.avail.ready().cloned()
}

/// Number of open pull requests, once the default list is loaded (for the tab bar).
pub fn open_prs(app: &App) -> usize {
    let st = &app.github.pulls;
    let first_page = PrQuery {
        more: 0,
        ..st.query.clone()
    };
    if first_page == Default::default() && st.list.known() {
        st.list.items.len()
    } else {
        0
    }
}

/// Is the count of open pull requests only a lower bound (the list was cut at its page size)?
pub fn open_prs_capped(app: &App) -> bool {
    let st = &app.github.pulls;
    open_prs(app) > 0 && st.list.items.len() >= st.query.limit()
}

pub fn set_section(app: &mut App, section: Section) {
    app.github.section = section;
    sync(app);
}

fn step_section(app: &mut App, dir: isize) {
    let n = Section::ALL.len() as isize;
    let i = (app.github.section.index() as isize + dir).rem_euclid(n) as usize;
    set_section(app, Section::ALL[i]);
}

pub fn sync(app: &mut App) {
    if !app.github_ready() {
        return;
    }
    match app.github.section {
        Section::Pulls => pulls::sync(app),
        Section::Issues => issues::sync(app),
        Section::Runs => runs::sync(app),
    }
}

/// Called on every tick while the tab is open: refresh lists that got old, fetch what the
/// selection needs.
pub fn poll(app: &mut App) {
    if !app.github_ready() {
        return;
    }
    match app.github.section {
        Section::Pulls => pulls::poll(app),
        Section::Issues => issues::poll(app),
        Section::Runs => runs::poll(app),
    }
}

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    if !app.github_ready() {
        return false;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if (ctrl && key.code == KeyCode::Char('r')) || key.code == KeyCode::F(5) {
        refresh(app);
        return true;
    }
    if !ctrl {
        match key.code {
            KeyCode::Char(',') => {
                step_section(app, -1);
                return true;
            }
            KeyCode::Char('.') => {
                step_section(app, 1);
                return true;
            }
            _ => {}
        }
    }
    match app.github.section {
        Section::Pulls => pulls::on_key(app, key),
        Section::Issues => issues::on_key(app, key),
        Section::Runs => runs::on_key(app, key),
    }
}

// ------------------------------------------------------------------------ mouse

/// A click on row `index` of the list (a double click opens it).
pub fn click_row(app: &mut App, index: usize, double: bool) {
    match app.github.section {
        Section::Pulls => {
            let st = &mut app.github.pulls;
            st.list.selected = index.min(st.list.items.len().saturating_sub(1));
            st.focus = pulls::Focus::List;
        }
        Section::Issues => {
            let st = &mut app.github.issues;
            st.list.selected = index.min(st.list.items.len().saturating_sub(1));
            st.focus = issues::Focus::List;
        }
        Section::Runs => {
            let st = &mut app.github.runs;
            st.list.selected = index.min(st.list.items.len().saturating_sub(1));
            st.focus = runs::Focus::List;
        }
    }
    if double {
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }
}

/// A click on a pane away from its rows: give it the keyboard focus.
pub fn click_pane(app: &mut App, pane: Pane, y: u16) {
    let to_detail = pane != Pane::GhList;
    match app.github.section {
        Section::Pulls => {
            let st = &mut app.github.pulls;
            if to_detail && st.list.items.is_empty() {
                return;
            }
            st.focus = if to_detail {
                pulls::Focus::Detail
            } else {
                pulls::Focus::List
            };
            match pane {
                Pane::GhText => st.show_diff = false,
                Pane::GhDiff => {
                    st.show_diff = true;
                    crate::mouse::click_diff(&mut st.diff, y);
                }
                _ => {}
            }
        }
        Section::Issues => {
            let st = &mut app.github.issues;
            st.focus = if to_detail && !st.list.items.is_empty() {
                issues::Focus::Detail
            } else {
                issues::Focus::List
            };
        }
        Section::Runs => {
            let st = &mut app.github.runs;
            st.focus = if to_detail && !st.list.items.is_empty() {
                runs::Focus::Detail
            } else {
                runs::Focus::List
            };
        }
    }
}

fn list_scroll(app: &mut App) -> &mut Scroll {
    match app.github.section {
        Section::Pulls => &mut app.github.pulls.list.scroll,
        Section::Issues => &mut app.github.issues.list.scroll,
        Section::Runs => &mut app.github.runs.list.scroll,
    }
}

fn text_view(app: &mut App) -> &mut TextView {
    match app.github.section {
        Section::Pulls => &mut app.github.pulls.text,
        Section::Issues => &mut app.github.issues.text,
        Section::Runs => &mut app.github.runs.text,
    }
}

/// Scrollbar click or drag: move the pane to `ratio` (0.0 top .. 1.0 bottom).
pub fn scroll_to(app: &mut App, pane: Pane, ratio: f64) {
    match pane {
        Pane::GhList => list_scroll(app).set_ratio(ratio),
        Pane::GhText => text_view(app).set_scroll_ratio(ratio),
        Pane::GhDiff => app.github.pulls.diff.set_scroll_ratio(ratio),
        _ => {}
    }
}

pub fn wheel(app: &mut App, pane: Pane, delta: isize) {
    match pane {
        Pane::GhList => list_scroll(app).by(delta),
        Pane::GhText => text_view(app).scroll_by(delta),
        Pane::GhDiff => app.github.pulls.diff.scroll_by(delta),
        _ => {}
    }
}

// ------------------------------------------------------------------ key helpers

/// `j k g G` and paging on a list of `len` rows; true when the key was one of them.
pub fn nav(selected: &mut usize, len: usize, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => move_sel(selected, len, 1),
        KeyCode::Char('k') | KeyCode::Up => move_sel(selected, len, -1),
        KeyCode::Char('g') | KeyCode::Home => *selected = 0,
        KeyCode::Char('G') | KeyCode::End => *selected = len.saturating_sub(1),
        KeyCode::PageDown => move_sel(selected, len, 10),
        KeyCode::PageUp => move_sel(selected, len, -10),
        _ => return false,
    }
    true
}

/// Scroll keys for a text pane; true when the key was one of them.
pub fn scroll_keys(view: &mut TextView, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('j') | KeyCode::Down if !ctrl => view.scroll_by(1),
        KeyCode::Char('k') | KeyCode::Up if !ctrl => view.scroll_by(-1),
        KeyCode::Char('g') | KeyCode::Home => view.top(),
        KeyCode::Char('G') | KeyCode::End => view.bottom(),
        KeyCode::PageDown => view.page(1),
        KeyCode::PageUp => view.page(-1),
        KeyCode::Char('d') if ctrl => view.half_page(1),
        KeyCode::Char('u') if ctrl => view.half_page(-1),
        _ => return false,
    }
    true
}

/// Put `text` on the clipboard of the terminal (OSC 52), like the commit hash in History.
pub fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
    let _ = out.flush();
}

// ---------------------------------------------------------------------- drawing

/// The colour and glyph that stand for a check or run result.
pub fn bucket_style(b: Bucket) -> (&'static str, Color) {
    match b {
        Bucket::Pass => ("✓", theme::OK),
        Bucket::Fail => ("✗", theme::ERR),
        Bucket::Pending => ("●", theme::WARN),
        Bucket::Skip => ("○", theme::MUTED),
    }
}

/// Why the tab has nothing to show; also used by the Settings tab.
pub fn explain(avail: &Availability) -> (String, String) {
    match avail {
        Availability::Unknown => ("Checking GitHub…".into(), String::new()),
        Availability::Disabled => (
            "GitHub integration is switched off".into(),
            "Turn it on in Settings → GitHub.".into(),
        ),
        Availability::Missing => (
            "The GitHub CLI (gh) was not found".into(),
            "Install it from https://cli.github.com and make sure `gh` is on your PATH.".into(),
        ),
        Availability::NotLoggedIn => (
            "gh is not logged in".into(),
            "Run `gh auth login` (Settings → GitHub does it for you).".into(),
        ),
        Availability::NoGithubRemote => (
            "No GitHub remote".into(),
            "None of this repository's remotes points to a GitHub host that gh knows.".into(),
        ),
        Availability::Unreachable(msg) => (
            "GitHub could not be reached".into(),
            format!("{msg}\n\nPress r to try again."),
        ),
        Availability::Ready(i) => (
            format!(
                "{} on {}",
                i.name_with_owner,
                if i.host.is_empty() {
                    "github.com"
                } else {
                    &i.host
                }
            ),
            match &i.user {
                Some(u) => format!("Logged in as {u} ({} access)", i.permission.to_lowercase()),
                None => String::new(),
            },
        ),
    }
}

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let [chips, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).areas(area);
    if app.gh.avail.ready().is_none() {
        let (head, detail) = explain(&app.gh.avail);
        f.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::styled(head, theme::bold()),
                Line::raw(""),
                Line::styled(detail, theme::muted()),
            ])
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
            body,
        );
        return;
    }
    draw_chips(app, f, chips);
    match app.github.section {
        Section::Pulls => pulls::draw(app, f, body),
        Section::Issues => issues::draw(app, f, body),
        Section::Runs => runs::draw(app, f, body),
    }
}

fn draw_chips(app: &mut App, f: &mut Frame, area: Rect) {
    let st = &app.github;
    let counts = [
        if st.pulls.list.known() {
            count_label(st.pulls.list.items.len(), st.pulls.query.limit())
        } else {
            String::new()
        },
        if st.issues.list.known() {
            count_label(st.issues.list.items.len(), st.issues.query.limit())
        } else {
            String::new()
        },
        if st.runs.list.items.iter().any(|r| r.is_active()) {
            " ●".to_string()
        } else {
            String::new()
        },
    ];
    let mut spans = vec![Span::raw(" ")];
    let mut x = area.x + 1;
    for (i, section) in Section::ALL.iter().enumerate() {
        let label = format!(" {}{} ", section.title(), counts[i]);
        let style = if *section == st.section {
            Style::new()
                .fg(Color::Black)
                .bg(theme::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Gray)
        };
        let w = width(&label) as u16;
        app.hits.add(Rect::new(x, area.y, w, 1), Hit::Section(i));
        x += w + 1;
        spans.push(Span::styled(label, style));
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(", . switch", theme::muted()));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    if let Some(info) = app.gh.avail.ready() {
        let who = info
            .user
            .as_deref()
            .map(|u| format!(" · @{u}"))
            .unwrap_or_default();
        f.render_widget(
            Paragraph::new(Span::styled(
                format!("{}{who} ", info.name_with_owner),
                theme::muted(),
            ))
            .alignment(Alignment::Right),
            area,
        );
    }
}

fn count_label(n: usize, limit: usize) -> String {
    if n >= limit {
        format!(" ({n}+)")
    } else {
        format!(" ({n})")
    }
}

/// The user has reached the end of a list that came back full, so there may be more: ask for
/// the next page. True when the query grew (the list is then stale and gets fetched).
pub fn next_page<Q: Paged, T>(query: &mut Q, listing: &Listing<T>) -> bool {
    let arrived = listing
        .loaded
        .as_ref()
        .is_some_and(|(k, _)| *k == query.key());
    let scroll = &listing.scroll;
    let at_end = listing.selected + 1 >= listing.items.len()
        || (scroll.total > 0 && scroll.offset >= scroll.max_offset());
    arrived
        && listing.error.is_none()
        && listing.items.len() >= query.limit()
        && at_end
        && query.grow()
}

/// A bordered list with the loading, error and empty states every section shares.
#[allow(clippy::too_many_arguments)]
pub fn draw_listing<T>(
    f: &mut Frame,
    hits: &mut Hits,
    area: Rect,
    title: Line<'static>,
    focused: bool,
    listing: &mut Listing<T>,
    loading: bool,
    row_h: u16,
    empty: &str,
    build: impl Fn(&T, usize) -> Vec<Line<'static>>,
) {
    let block = pane_block(title, focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if listing.items.is_empty() {
        hits.add(area, Hit::Area(Pane::GhList));
        let lines = match (&listing.error, loading || listing.loaded.is_none()) {
            (Some(e), _) => vec![
                Line::raw(""),
                Line::styled("Could not load", Style::new().fg(theme::ERR)),
                Line::styled(e.clone(), theme::muted()),
                Line::styled("Press r to try again", theme::muted()),
            ],
            (None, true) => vec![Line::raw(""), Line::styled("Loading…", theme::muted())],
            (None, false) => vec![
                Line::raw(""),
                Line::styled(empty.to_string(), theme::muted()),
            ],
        };
        f.render_widget(
            Paragraph::new(lines)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }
    let spec = RowList {
        pane: Pane::GhList,
        outer: area,
        inner,
        total: listing.items.len(),
        row_h,
        selected: Some(listing.selected),
        highlight: theme::selected(),
    };
    let Listing { items, scroll, .. } = listing;
    render_rows(f, hits, &spec, scroll, |i| {
        (
            ListItem::new(build(&items[i], inner.width as usize)),
            Some(i),
        )
    });
}

/// ` Title (n) ⠋ ` for the border of a list: the count, a spinner while loading, a warning
/// when the last refresh failed.
pub fn list_title<T>(
    name: &str,
    listing: &Listing<T>,
    loading: bool,
    focused: bool,
    frame: u64,
    limit: usize,
) -> Line<'static> {
    let mut text = format!("{name} ({})", count_text(listing.items.len(), limit));
    if loading {
        text.push(' ');
        text.push_str(spinner_frame(frame));
    }
    if listing.error.is_some() && !listing.items.is_empty() {
        text.push_str(" ⚠ refresh failed");
    }
    crate::views::title(text, focused)
}

fn count_text(n: usize, limit: usize) -> String {
    if n >= limit {
        format!("{n}+")
    } else {
        n.to_string()
    }
}

/// `title` clipped to `w` columns.
pub fn clip(s: &str, w: usize) -> String {
    crate::util::truncate(s, w)
}

/// A one-line summary of labels: `[bug] [help wanted]`.
pub fn labels_text(labels: &[crate::gh::Label]) -> String {
    labels
        .iter()
        .map(|l| format!("[{}]", l.name))
        .collect::<Vec<_>>()
        .join(" ")
}
