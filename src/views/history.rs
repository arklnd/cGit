use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph, Wrap};
use std::collections::HashSet;
use std::thread;
use std::time::{Duration, Instant};

use crate::action::{Action, GitCmd};
use crate::app::App;
use crate::cache::Lru;
use crate::diffview::{self, DiffSlot, DiffView, ViewOpts};
use crate::git::log::LogScope;
use crate::git::{Commit, CommitFile, Git, RefKind, RefLabel};
use crate::graph::{self, Graph};
use crate::graphview;
use crate::hits::{Hit, Hits, Pane};
use crate::jobs::JobResult;
use crate::listview::{RowList, Scroll, render_rows};
use crate::panes::{self, Divider};
use crate::popup::{ConfirmPopup, InputPopup, MenuPopup, Popup};
use crate::theme;
use crate::util::{truncate, width};
use crate::views::{copy_commit_hash, copy_hash_chip, move_sel, pane_block, title};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Focus {
    #[default]
    Graph,
    Files,
    Diff,
}

#[derive(Clone, Debug)]
pub struct Detail {
    pub parents: Vec<String>,
    pub body: String,
    pub files: Vec<CommitFile>,
}

/// What the user is looking at but has not finished loading. The background jobs only start
/// once the selection has stayed put for [`DEBOUNCE`], so holding `j` never queues up git.
#[derive(Clone, Debug)]
pub struct Want {
    pub hash: String,
    pub file_sel: usize,
    pub since: Instant,
}

#[derive(Default)]
pub struct State {
    /// Loaded commits, newest first (topological order).
    pub commits: Vec<Commit>,
    /// Lane layout of `commits`, computed once per load.
    pub graph: Graph,
    pub selected: usize,
    pub graph_scroll: Scroll,
    pub scope: LogScope,
    pub limit: usize,
    pub exhausted: bool,
    pub loading_more: bool,
    /// Details of the selected commit, once loaded.
    pub detail: Option<Detail>,
    /// The commit that `file_sel`, `detail` and `diff` belong to.
    pub shown_hash: Option<String>,
    /// 0 = all files, n = file n-1
    pub file_sel: usize,
    pub files_scroll: Scroll,
    pub diff: DiffView,
    pub diff_key: Option<(String, usize)>,
    /// The diff for `diff_key` is still being loaded.
    pub diff_pending: bool,
    pub focus: Focus,
    pub zoom: bool,
    pub search: String,
    /// A search by hash is looking for a commit that is not loaded yet.
    pub searching: bool,

    pub want: Option<Want>,
    pub inflight: HashSet<String>,
    pub details: Lru<String, Detail, 64>,
    pub diffs: Lru<(String, usize), String, 24>,
}

pub const PAGE: usize = 300;
/// How long the selection must rest before details are fetched in the background.
const DEBOUNCE: Duration = Duration::from_millis(70);
/// Diffs bigger than this are not cached.
const MAX_CACHED_DIFF: usize = 2_000_000;

pub fn selected_commit(st: &State) -> Option<&Commit> {
    st.commits.get(st.selected)
}

pub fn reload(app: &mut App) {
    let limit = app.history.limit.max(PAGE);
    app.history.limit = limit;
    match app.git.log(&app.history.scope, limit, &app.remotes) {
        Ok(rows) => apply_rows(app, rows, limit),
        Err(e) => app.flash_err(e),
    }
}

fn apply_rows(app: &mut App, commits: Vec<Commit>, limit: usize) {
    // looking at the newest commit? keep following the tip after commits, pulls and checkouts
    let keep = selected_commit(&app.history)
        .filter(|_| app.history.selected > 0)
        .map(|c| c.hash.clone());
    let st = &mut app.history;
    st.exhausted = commits.len() < limit;
    st.graph = graph::layout(&commits);
    st.selected = keep
        .and_then(|h| commits.iter().position(|c| c.hash == h))
        .unwrap_or(0)
        .min(commits.len().saturating_sub(1));
    st.commits = commits;
}

fn load_detail(git: &Git, commit: &Commit) -> Detail {
    Detail {
        parents: commit.parents.clone(),
        body: git.commit_body(&commit.hash),
        files: git
            .commit_files(&commit.hash, &commit.parents)
            .unwrap_or_default(),
    }
}

/// What is already known without asking git: enough to show the commit instantly.
fn provisional_detail(commit: &Commit) -> Detail {
    Detail {
        parents: commit.parents.clone(),
        body: commit.subject.clone(),
        files: Vec::new(),
    }
}

fn show_diff(st: &mut State, text: Result<String, String>) {
    match text {
        Ok(t) if t.trim().is_empty() => st
            .diff
            .set_message("No changes in this commit (empty or merge)"),
        Ok(t) => st.diff.set_text(&t, false),
        Err(e) => st.diff.set_message(e),
    }
}

pub fn sync(app: &mut App) {
    let Some(commit) = selected_commit(&app.history).cloned() else {
        let st = &mut app.history;
        st.detail = None;
        st.shown_hash = None;
        st.diff_key = None;
        st.want = None;
        st.diff.set_message("No commits yet");
        return;
    };
    let immediate = !app.jobs.enabled;
    let git = &app.git;
    let st = &mut app.history;

    // a different commit than last time: forget everything that belonged to the old one
    if st.shown_hash.as_deref() != Some(commit.hash.as_str()) {
        st.shown_hash = Some(commit.hash.clone());
        st.file_sel = 0;
        st.files_scroll = Scroll::default();
        st.detail = st.details.get(&commit.hash).cloned();
        st.diff_key = None;
        st.diff_pending = false;
    }

    // message body and file list
    if st.detail.is_none() && immediate {
        let d = load_detail(git, &commit);
        st.details.insert(commit.hash.clone(), d.clone());
        st.detail = Some(d);
    }

    // the diff of the chosen file (or of the whole commit)
    let key = (commit.hash.clone(), st.file_sel);
    if st.diff_key.as_ref() != Some(&key) {
        st.diff_key = Some(key.clone());
        st.diff_pending = false;
        if let Some(text) = st.diffs.get(&key).cloned() {
            show_diff(st, Ok(text));
        } else if immediate {
            let file = st
                .detail
                .as_ref()
                .and_then(|d| st.file_sel.checked_sub(1).and_then(|i| d.files.get(i)));
            let res = git
                .commit_diff(&commit.hash, &commit.parents, file)
                .map_err(|e| e.to_string());
            if let Ok(t) = &res {
                st.diffs.insert(key, t.clone());
            }
            show_diff(st, res);
        } else {
            st.diff.set_message("Loading diff…");
            st.diff_pending = true;
        }
    }

    // anything still missing is fetched in the background once the selection settles
    let missing = st.detail.is_none() || st.diff_pending;
    if !missing {
        st.want = None;
    } else if st
        .want
        .as_ref()
        .is_none_or(|w| w.hash != commit.hash || w.file_sel != st.file_sel)
    {
        st.want = Some(Want {
            hash: commit.hash.clone(),
            file_sel: st.file_sel,
            since: Instant::now(),
        });
    }
}

fn spawn_detail(app: &mut App, commit: &Commit) {
    let key = format!("d:{}", commit.hash);
    if !app.history.inflight.insert(key) {
        return;
    }
    let (git, tx, commit) = (app.git.clone(), app.jobs.tx.clone(), commit.clone());
    thread::spawn(move || {
        let data = Ok(load_detail(&git, &commit));
        let _ = tx.send(JobResult::Detail {
            hash: commit.hash,
            data,
        });
    });
}

fn spawn_diff(app: &mut App, commit: &Commit) {
    let st = &app.history;
    let file_sel = st.file_sel;
    let file = st.detail.as_ref().and_then(|d| {
        file_sel
            .checked_sub(1)
            .and_then(|i| d.files.get(i))
            .cloned()
    });
    if file_sel > 0 && file.is_none() {
        return; // the file list is not loaded yet; the diff is requested after it arrives
    }
    let key = format!("x:{}:{file_sel}", commit.hash);
    if !app.history.inflight.insert(key) {
        return;
    }
    let (git, tx, commit) = (app.git.clone(), app.jobs.tx.clone(), commit.clone());
    let diff_gen = app.diff_gen;
    thread::spawn(move || {
        let text = git
            .commit_diff(&commit.hash, &commit.parents, file.as_ref())
            .map_err(|e| e.to_string());
        let _ = tx.send(JobResult::Diff {
            hash: commit.hash,
            file_sel,
            diff_gen,
            text,
        });
    });
}

/// Called on every tick: start debounced work and page in more history.
pub fn poll(app: &mut App) {
    maybe_load_more(app);
    let Some(want) = app.history.want.clone() else {
        return;
    };
    if want.since.elapsed() < DEBOUNCE {
        return;
    }
    let Some(commit) = selected_commit(&app.history).cloned() else {
        app.history.want = None;
        return;
    };
    if commit.hash != want.hash || app.history.file_sel != want.file_sel {
        return; // the selection moved on; `sync` has already made a fresh request
    }
    if app.history.detail.is_none() {
        spawn_detail(app, &commit);
    }
    if app.history.diff_pending {
        spawn_diff(app, &commit);
    }
    app.history.want = None;
}

pub fn on_detail(app: &mut App, hash: String, data: Result<Detail, String>) {
    let st = &mut app.history;
    st.inflight.remove(&format!("d:{hash}"));
    let Ok(detail) = data else { return };
    st.details.insert(hash.clone(), detail.clone());
    if st.shown_hash.as_deref() == Some(hash.as_str()) && st.detail.is_none() {
        st.detail = Some(detail);
        // a file diff that had to wait for the file list can go now
        if st.diff_pending {
            st.want = Some(Want {
                hash,
                file_sel: st.file_sel,
                since: Instant::now() - DEBOUNCE,
            });
        }
    }
}

pub fn on_diff(
    app: &mut App,
    hash: String,
    file_sel: usize,
    diff_gen: u64,
    text: Result<String, String>,
) {
    let current_gen = app.diff_gen;
    let st = &mut app.history;
    st.inflight.remove(&format!("x:{hash}:{file_sel}"));
    if diff_gen != current_gen {
        return; // requested with display options that have changed since
    }
    let key = (hash, file_sel);
    if let Ok(t) = &text
        && t.len() <= MAX_CACHED_DIFF
    {
        st.diffs.insert(key.clone(), t.clone());
    }
    if st.diff_key.as_ref() == Some(&key) && st.diff_pending {
        st.diff_pending = false;
        show_diff(st, text);
    }
}

/// Apply a log fetched together with a refresh, unless the scope was changed in the meantime.
pub fn apply_log(app: &mut App, scope: LogScope, limit: usize, rows: Vec<Commit>) {
    if scope != app.history.scope {
        return;
    }
    app.history.limit = app.history.limit.max(limit);
    apply_rows(app, rows, limit);
}

pub fn on_log(app: &mut App, scope: LogScope, limit: usize, rows: Result<Vec<Commit>, String>) {
    app.history.loading_more = false;
    if scope != app.history.scope || limit != app.history.limit {
        return; // superseded, e.g. the scope was toggled meanwhile
    }
    match rows {
        Ok(rows) => apply_rows(app, rows, limit),
        Err(e) => app.flash_err(e),
    }
}

/// Is there anything left to wait for?
pub fn busy(st: &State) -> bool {
    st.want.is_some() || !st.inflight.is_empty() || st.loading_more || st.searching
}

/// Load the next page of history when the selection or the viewport gets close to the end.
pub fn maybe_load_more(app: &mut App) {
    let st = &app.history;
    if st.exhausted || st.loading_more || st.commits.is_empty() {
        return;
    }
    let by_selection = st.selected + 25 >= st.commits.len();
    let by_viewport = st.graph_scroll.offset + st.graph_scroll.cap + 40 >= st.commits.len();
    if !(by_selection || by_viewport) {
        return;
    }
    app.history.limit += PAGE;
    if app.jobs.enabled {
        app.history.loading_more = true;
        let (git, tx, remotes) = (app.git.clone(), app.jobs.tx.clone(), app.remotes.clone());
        let (scope, limit) = (app.history.scope.clone(), app.history.limit);
        thread::spawn(move || {
            let rows = git.log(&scope, limit, &remotes).map_err(|e| e.to_string());
            let _ = tx.send(JobResult::Log { scope, limit, rows });
        });
    } else {
        reload(app);
    }
}

pub fn search(app: &mut App, query: String) {
    app.history.search = query.clone();
    app.history.searching = false;
    if query.is_empty() {
        return;
    }
    let hashes = hash_queries(&query).unwrap_or_default();
    let found = find_loaded(app, 1, true);
    // Hashes with no commit among the loaded ones may still belong to an older commit. A single
    // hash only goes looking when nothing else matched; with several, every one is looked for.
    let missing = unloaded(&app.history.commits, &hashes);
    if !missing.is_empty() && !app.history.exhausted && (hashes.len() > 1 || !found) {
        search_hash(app, query, missing, !found);
        return;
    }
    report(app, &query, hashes.len(), &missing, found);
}

/// The query as one or more (partial) commit hashes, separated by spaces or commas: each is four
/// to forty hex digits, like git accepts. `None` when it is anything else, i.e. plain text.
fn hash_queries(q: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for part in q
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|p| !p.is_empty())
    {
        if !(4..=40).contains(&part.len()) || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let hash = part.to_ascii_lowercase();
        if !out.contains(&hash) {
            out.push(hash);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn has_hash(c: &Commit, hashes: &[String]) -> bool {
    hashes.iter().any(|h| c.hash.starts_with(h.as_str()))
}

/// The hashes that none of `commits` starts with.
fn unloaded(commits: &[Commit], hashes: &[String]) -> Vec<String> {
    hashes
        .iter()
        .filter(|h| !commits.iter().any(|c| c.hash.starts_with(h.as_str())))
        .cloned()
        .collect()
}

/// `q` is lowercase.
fn matches(c: &Commit, q: &str) -> bool {
    c.subject.to_lowercase().contains(q)
        || c.author.to_lowercase().contains(q)
        || c.hash.starts_with(q)
        || c.refs.iter().any(|r| r.name.to_lowercase().contains(q))
}

/// Jump to the next (`dir` = 1) or previous (-1) commit that satisfies `pred`, wrapping around.
fn scan(app: &mut App, dir: isize, include_current: bool, pred: impl Fn(&Commit) -> bool) -> bool {
    let n = app.history.commits.len() as isize;
    let start = app.history.selected as isize;
    for step in 0..n {
        let off = if include_current { step } else { step + 1 };
        let i = (start + dir * off).rem_euclid(n) as usize;
        if app.history.commits.get(i).is_some_and(&pred) {
            app.history.selected = i;
            return true;
        }
    }
    false
}

/// Jump to the next (`dir` = 1) or previous (-1) match among the loaded commits. Several hashes
/// match by hash only; if none of them is a commit it is searched as text, so words that happen
/// to look like hashes ("dead beef") still work.
fn find_loaded(app: &mut App, dir: isize, include_current: bool) -> bool {
    let q = app.history.search.trim().to_lowercase();
    if q.is_empty() {
        return false;
    }
    if let Some(hashes) = hash_queries(&q).filter(|h| h.len() > 1)
        && scan(app, dir, include_current, |c| has_hash(c, &hashes))
    {
        return true;
    }
    scan(app, dir, include_current, |c| matches(c, &q))
}

fn find(app: &mut App, dir: isize, include_current: bool) {
    if app.history.search.is_empty() {
        return;
    }
    if !find_loaded(app, dir, include_current) {
        let q = &app.history.search;
        app.flash_info(format!("No commit matches '{q}'"));
    }
}

/// Say what a hash search came to. `total` hashes were asked for, `not_found` of them are no
/// commit of this scope, and `found` tells whether anything matched at all.
fn report(app: &mut App, query: &str, total: usize, not_found: &[String], found: bool) {
    if !found {
        app.flash_info(format!("No commit matches '{query}'"));
    } else if total > 1 && !not_found.is_empty() && not_found.len() < total {
        app.flash_info(format!(
            "Found {} of {total} hashes (not found: {})",
            total - not_found.len(),
            not_found.join(", ")
        ));
    }
}

/// What looking for old commits by hash came back with.
pub struct Located {
    /// The log fetched far enough to include every hash that was found, as `(limit, rows)`;
    /// `None` when none was.
    pub log: Option<(usize, Vec<Commit>)>,
    /// The hashes that are not a commit of this scope.
    pub not_found: Vec<String>,
}

/// Fetch the log far enough to include the commits with these hashes (plus a page of margin so
/// the jump does not immediately page in more).
fn fetch_through(
    git: &Git,
    scope: &LogScope,
    prefixes: &[String],
    remotes: &[String],
) -> Result<Located, String> {
    let positions = git.locate_all(scope, prefixes).map_err(|e| e.to_string())?;
    let not_found = prefixes
        .iter()
        .zip(&positions)
        .filter(|(_, at)| at.is_none())
        .map(|(p, _)| p.clone())
        .collect();
    let Some(deepest) = positions.iter().flatten().max() else {
        return Ok(Located {
            log: None,
            not_found,
        });
    };
    let limit = (deepest + 1).div_ceil(PAGE) * PAGE + PAGE;
    let rows = git.log(scope, limit, remotes).map_err(|e| e.to_string())?;
    Ok(Located {
        log: Some((limit, rows)),
        not_found,
    })
}

/// Look for the commits with these hashes in the background (inline when jobs are off).
fn search_hash(app: &mut App, query: String, prefixes: Vec<String>, jump: bool) {
    let scope = app.history.scope.clone();
    if app.jobs.enabled {
        app.history.searching = true;
        let (git, tx, remotes) = (app.git.clone(), app.jobs.tx.clone(), app.remotes.clone());
        thread::spawn(move || {
            let found = fetch_through(&git, &scope, &prefixes, &remotes);
            let _ = tx.send(JobResult::HashSearch {
                scope,
                query,
                jump,
                found,
            });
        });
    } else {
        let found = fetch_through(&app.git, &scope, &prefixes, &app.remotes);
        on_hash_search(app, scope, query, jump, found);
    }
}

pub fn on_hash_search(
    app: &mut App,
    scope: LogScope,
    query: String,
    jump: bool,
    found: Result<Located, String>,
) {
    if scope != app.history.scope || app.history.search != query {
        return; // the scope was toggled or another search started meanwhile
    }
    app.history.searching = false;
    let located = match found {
        Ok(l) => l,
        Err(e) => return app.flash_err(e),
    };
    let hashes = hash_queries(&query).unwrap_or_default();
    let any = located.log.is_some();
    if let Some((limit, rows)) = located.log {
        app.history.loading_more = false;
        app.history.limit = limit;
        apply_rows(app, rows, limit);
        if jump {
            scan(app, 1, true, |c| has_hash(c, &hashes));
        }
    }
    report(app, &query, hashes.len(), &located.not_found, any || !jump);
}

fn move_commit(app: &mut App, delta: isize) {
    let len = app.history.commits.len();
    move_sel(&mut app.history.selected, len, delta);
    maybe_load_more(app);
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
                    "Matches subject, author, ref or commit hash(es) (n / N to repeat)",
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
        KeyCode::Char('y') => copy_hash(app),
        KeyCode::Char('Y') => copy_parent(app, None),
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
    app.history.loading_more = false;
    app.history.searching = false;
    reload(app);
    let msg = match app.history.scope {
        LogScope::All => "Showing all branches",
        LogScope::Head => "Showing the current branch only",
    };
    app.flash_info(msg);
    true
}

/// Copy the full hash of the selected commit: the `y` key in every pane, and a click on the hash
/// or on the chip in the details.
pub fn copy_hash(app: &mut App) {
    let Some(commit) = selected_commit(&app.history) else {
        return;
    };
    let hash = commit.hash.clone();
    copy_commit_hash(app, "commit ", &hash);
}

/// What a parent is called in a message: "parent" for the only one, "parent 2" among several.
fn parent_name(count: usize, index: usize) -> String {
    if count > 1 {
        format!("parent {} ", index + 1)
    } else {
        "parent ".to_string()
    }
}

/// Copy the full hash of a parent of the selected commit. A click on a parent in the details
/// names it (`Some`); the `Y` key (`None`) takes the only parent, and for a merge asks which one.
pub fn copy_parent(app: &mut App, index: Option<usize>) {
    let Some(commit) = selected_commit(&app.history) else {
        return;
    };
    let (parents, short) = (commit.parents.clone(), commit.short().to_string());
    let count = parents.len();
    match (index, count) {
        (_, 0) => app.flash_info("This commit has no parent: it is the first one"),
        (Some(i), _) => {
            if let Some(hash) = parents.get(i) {
                copy_commit_hash(app, &parent_name(count, i), hash);
            }
        }
        (None, 1) => copy_commit_hash(app, &parent_name(1, 0), &parents[0]),
        (None, _) => {
            let items = parents
                .into_iter()
                .enumerate()
                .map(|(i, hash)| {
                    let subject = app
                        .history
                        .commits
                        .iter()
                        .find(|c| c.hash == hash)
                        .map(|c| format!("  {}", truncate(&c.subject, 50)))
                        .unwrap_or_default();
                    let label = format!("Parent {}  {}{subject}", i + 1, short_hash(&hash));
                    let action = Action::Custom(Box::new(move |app: &mut App| {
                        copy_commit_hash(app, &parent_name(count, i), &hash);
                    }));
                    (label, action)
                })
                .collect();
            app.popup = Some(Popup::Menu(MenuPopup::new(
                format!("Copy a parent hash of {short}"),
                items,
            )));
        }
    }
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
        KeyCode::Char('y') => copy_hash(app),
        KeyCode::Char('Y') => copy_parent(app, None),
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
        KeyCode::Char('e') => {
            let target = diff.edit_target();
            app.edit_hunk(target);
        }
        KeyCode::Char('y') => copy_hash(app),
        KeyCode::Char('Y') => copy_parent(app, None),
        _ => return false,
    }
    true
}

// ------------------------------------------------------------------ drawing

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let opts = app.view_opts();
    let files_split = app.settings.splits.get(Divider::HistoryFiles);
    let st = &mut app.history;
    let hits = &mut app.hits;
    if st.zoom {
        draw_detail(st, hits, f, area, opts, files_split);
    } else {
        let default = (area.width * 46 / 100).clamp(30.min(area.width), 100);
        let saved = app.settings.splits.get(Divider::History);
        let w = panes::columns(hits, Divider::History, area, saved, default);
        let [left, right] =
            Layout::horizontal([Constraint::Length(w), Constraint::Min(10)]).areas(area);
        draw_graph(st, hits, f, left);
        draw_detail(st, hits, f, right, opts, files_split);
    }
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

/// One commit as text: its slice of the graph (`gw` columns), then hash, badges and subject.
fn row_line(c: &Commit, graph: &graph::GraphRow, gw: usize, w: usize) -> Line<'static> {
    let mut spans = graphview::row_spans(graph, gw, c.is_head());
    let mut used = gw;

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

fn draw_graph(st: &mut State, hits: &mut Hits, f: &mut Frame, area: Rect) {
    let focused = st.focus == Focus::Graph;
    let scope = match st.scope {
        LogScope::All => "all branches",
        LogScope::Head => "current branch",
    };
    let more = if st.exhausted { "" } else { "+" };
    let loading = if st.searching {
        " searching…"
    } else if st.loading_more {
        " loading…"
    } else {
        ""
    };
    let mut block = pane_block(title(format!("History · {scope}"), focused), focused).title_bottom(
        Line::styled(
            format!(
                " {}/{}{}{} ",
                st.selected + 1,
                st.commits.len(),
                more,
                loading
            ),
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

    if st.commits.is_empty() {
        f.render_widget(
            Paragraph::new("No commits yet")
                .alignment(Alignment::Center)
                .style(theme::muted()),
            inner,
        );
        return;
    }

    let w = inner.width as usize;
    let gw = graphview::width_for(&st.graph).clamp(3, (w / 3).max(4));
    let spec = RowList {
        pane: Pane::HistoryGraph,
        outer: area,
        inner,
        total: st.commits.len(),
        row_h: 1,
        selected: Some(st.selected),
        highlight: theme::selected(),
    };
    let (commits, rows) = (&st.commits, &st.graph.rows);
    render_rows(f, hits, &spec, &mut st.graph_scroll, |row| {
        let line = row_line(&commits[row], &rows[row], gw, w);
        (ListItem::new(line), Some(row))
    });
}

/// What the first line of the commit details starts with, before the hash.
const COMMIT_LABEL: &str = "commit ";
/// What the parents line starts with, and which line of the details it is (after the commit,
/// author and date lines), so that a click can be matched to the hash under it.
const PARENTS_LABEL: &str = "Parents ";
const PARENTS_ROW: u16 = 3;

/// The abbreviation of a hash shown on screen.
fn short_hash(hash: &str) -> &str {
    &hash[..hash.len().min(7)]
}

fn detail_info(c: &Commit, d: &Detail, loading: bool) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(vec![
            Span::styled(COMMIT_LABEL, theme::muted()),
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
        let p: Vec<&str> = d.parents.iter().map(|p| short_hash(p)).collect();
        let mut spans = vec![
            Span::styled(PARENTS_LABEL, theme::muted()),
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
    if loading {
        lines.push(Line::styled("…", theme::muted()));
    }
    lines
}

fn draw_detail(
    st: &mut State,
    hits: &mut Hits,
    f: &mut Frame,
    area: Rect,
    opts: ViewOpts,
    files_split: Option<u16>,
) {
    let Some(commit) = selected_commit(st).cloned() else {
        f.render_widget(pane_block(title("Commit", false), false), area);
        return;
    };
    // Show what the log already told us right away; the rest fills in when it has loaded.
    let loading = st.detail.is_none();
    let provisional;
    let detail: &Detail = match st.detail.as_ref() {
        Some(d) => d,
        None => {
            provisional = provisional_detail(&commit);
            &provisional
        }
    };

    let info = detail_info(&commit, detail, loading);
    let info_h = (info.len() as u16 + 2)
        .clamp(5, if st.zoom { 16 } else { 12 })
        .min(area.height / 2);
    // sized to the file count unless the user dragged the divider
    let files_h = ((detail.files.len() as u16 + 1).min(8) + 2).max(3);
    let max_files = (area.height - info_h).saturating_sub(panes::MIN_DIFF_ROWS);
    let files_h = panes::resolve(
        area.height,
        files_split,
        files_h.min(area.height / 3),
        panes::MIN_ROWS,
        max_files,
    );
    let [info_a, files_a, diff_a] = Layout::vertical([
        Constraint::Length(info_h),
        Constraint::Length(files_h),
        Constraint::Min(4),
    ])
    .areas(area);
    panes::rows(hits, Divider::HistoryFiles, files_a, area.height, max_files);

    let heading = title(format!("Commit {}", commit.short()), false);
    let heading_w = heading.width();
    let block = pane_block(heading, false);
    let inner = block.inner(info_a);
    f.render_widget(block, info_a);
    f.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), inner);
    copy_hash_chip(f, hits, info_a, heading_w);
    // the hash on the first line copies too, unless the line is narrow enough to wrap
    let label_w = width(COMMIT_LABEL) as u16;
    let hash_w = commit.hash.len() as u16;
    if inner.width >= label_w + hash_w {
        let at = Rect::new(inner.x + label_w, inner.y, hash_w, 1);
        hits.add(at.intersection(inner), Hit::CopyHash);
    }
    // so does each parent on the parents line (again only while the line does not wrap)
    let shown: Vec<&str> = commit.parents.iter().map(|p| short_hash(p)).collect();
    let line_w = width(PARENTS_LABEL) + shown.iter().map(|s| width(s) + 1).sum::<usize>();
    // (the sum counts a space after every hash, one more than the line has)
    if !shown.is_empty() && inner.width as usize + 1 >= line_w {
        let mut x = inner.x + width(PARENTS_LABEL) as u16;
        for (i, s) in shown.iter().enumerate() {
            let at = Rect::new(x, inner.y + PARENTS_ROW, width(s) as u16, 1);
            hits.add(at.intersection(inner), Hit::CopyParent(i));
            x += width(s) as u16 + 1;
        }
    }

    // files
    let files_focus = st.focus == Focus::Files;
    let total_a: u32 = detail.files.iter().filter_map(|f| f.added).sum();
    let total_d: u32 = detail.files.iter().filter_map(|f| f.deleted).sum();
    let count = if loading {
        "…".to_string()
    } else {
        detail.files.len().to_string()
    };
    let fblock = pane_block(
        title(format!("Files changed ({count})"), files_focus),
        files_focus,
    );
    let finner = fblock.inner(files_a);
    f.render_widget(fblock, files_a);
    let fw = finner.width as usize;
    let spec = RowList {
        pane: Pane::HistoryFiles,
        outer: files_a,
        inner: finner,
        total: if loading { 1 } else { detail.files.len() + 1 },
        row_h: 1,
        selected: Some(st.file_sel),
        highlight: if files_focus {
            theme::selected()
        } else {
            Style::new().bg(theme::SEL_BG)
        },
    };
    let files = &detail.files;
    render_rows(f, hits, &spec, &mut st.files_scroll, |row| {
        if row == 0 {
            let mut spans = vec![Span::styled(" ≡ ", theme::muted()), Span::raw("All files")];
            if loading {
                spans.push(Span::styled("  loading the file list…", theme::muted()));
            } else {
                spans.push(Span::styled(
                    format!("  +{total_a}"),
                    Style::new().fg(theme::OK),
                ));
                spans.push(Span::styled(
                    format!(" −{total_d}"),
                    Style::new().fg(theme::ERR),
                ));
            }
            return (ListItem::new(Line::from(spans)), Some(0));
        }
        let file = &files[row - 1];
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
        let line = Line::from(vec![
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
        ]);
        (ListItem::new(line), Some(row))
    });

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
    let slot = DiffSlot {
        hits,
        pane: Pane::HistoryDiff,
    };
    diffview::render(
        f,
        slot,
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
    fn e_in_a_commit_diff_opens_the_file_at_the_hunk() {
        let (_r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        app.on_key(press('j'));
        app.on_key(press('j'));
        let file = app.history.detail.as_ref().unwrap().files[0].path.clone();
        app.history.focus = Focus::Diff;
        app.on_key(press('e'));
        match app.external.take() {
            Some(crate::app::External::Editor { path, line }) => {
                assert_eq!(path, app.git.root.join(&file));
                assert_eq!(line, Some(1), "the commit added a one line file");
            }
            _ => panic!("no editor was requested"),
        }
    }

    #[test]
    fn e_in_the_files_list_does_not_open_an_editor() {
        let (_r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        app.history.focus = Focus::Files;
        app.on_key(press('e'));
        assert!(app.external.is_none());
    }

    #[test]
    fn y_copies_the_commit_hash_from_every_pane() {
        let (r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        app.on_key(press('j'));
        let want = selected_commit(&app.history).unwrap().hash.clone();
        assert_ne!(want, hash_of(&r, "HEAD"), "not just the newest commit");

        for focus in [Focus::Graph, Focus::Files, Focus::Diff] {
            app.history.focus = focus;
            app.flash = None;
            crate::util::take_copied();
            app.on_key(press('y'));
            assert_eq!(
                crate::util::take_copied().as_deref(),
                Some(want.as_str()),
                "{focus:?}: the full hash"
            );
            let f = app.flash.as_ref().unwrap_or_else(|| panic!("{focus:?}"));
            assert_eq!(
                f.text,
                format!("Copied commit {want} (needs a terminal with OSC 52 support)"),
                "{focus:?}: the message shows the whole hash"
            );
        }
    }

    #[test]
    fn capital_y_copies_a_parent_and_a_merge_asks_which_one() {
        let (r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        assert!(selected_commit(&app.history).unwrap().is_merge());
        let (p1, p2) = (hash_of(&r, "HEAD^1"), hash_of(&r, "HEAD^2"));
        let said = |what: &str, h: &str| {
            format!("Copied {what}{h} (needs a terminal with OSC 52 support)")
        };

        for focus in [Focus::Graph, Focus::Files, Focus::Diff] {
            app.history.focus = focus;
            app.flash = None;
            crate::util::take_copied();
            app.on_key(press('Y'));
            assert!(matches!(app.popup, Some(Popup::Menu(_))), "{focus:?}");
            assert_eq!(crate::util::take_copied(), None, "nothing before choosing");
            if focus == Focus::Graph {
                let screen = render(&mut app, 120, 30);
                assert!(
                    screen.contains("Parent 1") && screen.contains("main work"),
                    "{screen}"
                );
                assert!(
                    screen.contains("Parent 2") && screen.contains("feature work"),
                    "the subjects tell the parents apart:\n{screen}"
                );
            }
            app.on_key(press('2'));
            assert!(app.popup.is_none(), "{focus:?}");
            assert_eq!(crate::util::take_copied(), Some(p2.clone()), "{focus:?}");
            assert_eq!(app.flash.as_ref().unwrap().text, said("parent 2 ", &p2));
        }
        app.on_key(press('Y'));
        app.on_key(press('1'));
        assert_eq!(crate::util::take_copied(), Some(p1.clone()));
        assert_eq!(app.flash.as_ref().unwrap().text, said("parent 1 ", &p1));

        // an ordinary commit has one parent: no question
        let at = |app: &App, subject: &str| {
            app.history
                .commits
                .iter()
                .position(|c| c.subject == subject)
                .unwrap()
        };
        app.history.focus = Focus::Graph;
        app.history.selected = at(&app, "main work");
        let parent = hash_of(&r, "main^1^");
        app.on_key(press('Y'));
        assert!(app.popup.is_none());
        assert_eq!(crate::util::take_copied(), Some(parent.clone()));
        assert_eq!(app.flash.as_ref().unwrap().text, said("parent ", &parent));

        // the first commit has none
        app.history.selected = at(&app, "first commit");
        app.flash = None;
        app.on_key(press('Y'));
        assert!(app.popup.is_none());
        assert_eq!(crate::util::take_copied(), None);
        assert!(
            app.flash.as_ref().unwrap().text.contains("no parent"),
            "{:?}",
            app.flash.as_ref().map(|f| &f.text)
        );
    }

    #[test]
    fn capital_y_without_commits_does_nothing() {
        let r = TestRepo::new();
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::History);
        crate::util::take_copied();
        app.on_key(press('Y'));
        assert!(app.flash.is_none() && app.popup.is_none());
        assert_eq!(crate::util::take_copied(), None);
    }

    #[test]
    fn y_without_commits_does_nothing() {
        let r = TestRepo::new();
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::History);
        crate::util::take_copied();
        app.on_key(press('y'));
        assert!(app.flash.is_none());
        assert_eq!(crate::util::take_copied(), None);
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

    // ---- search by hash -------------------------------------------------------------

    fn hash_of(r: &TestRepo, rev: &str) -> String {
        r.git.run(["rev-parse", rev]).unwrap().trim().to_string()
    }

    #[test]
    fn hash_queries_are_four_to_forty_hex_digits_separated_by_spaces_or_commas() {
        let one = |q: &str| hash_queries(q);
        assert_eq!(one("abcd"), Some(vec!["abcd".to_string()]));
        assert_eq!(one(" ABCDEF1 "), Some(vec!["abcdef1".to_string()]));
        assert_eq!(one(&"a".repeat(40)), Some(vec!["a".repeat(40)]));
        assert_eq!(one("abc"), None, "too short to mean a hash");
        assert_eq!(one(&"a".repeat(41)), None);
        assert_eq!(one("fix bug"), None);
        assert_eq!(one("abcg"), None);
        assert_eq!(one(""), None);
        assert_eq!(one(" , "), None);

        let three = Some(vec!["abcd".into(), "ef01".into(), "2345".into()]);
        assert_eq!(one("abcd ef01 2345"), three);
        assert_eq!(one("abcd,ef01,2345"), three);
        assert_eq!(one("  abcd ,ef01,  2345,"), three);
        assert_eq!(one("ABCD\tef01\n2345"), three);
        assert_eq!(one("abcd ABCD abcd"), Some(vec!["abcd".to_string()]));
        assert_eq!(one("abcd ef01 fix"), None, "one word makes it text");
        assert_eq!(one("abcd ef0"), None, "so does one that is too short");
    }

    #[test]
    fn search_by_short_and_full_hash_selects_that_commit() {
        let (r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        let feature = hash_of(&r, "main^2"); // "feature work"
        let want = app
            .history
            .commits
            .iter()
            .position(|c| c.hash == feature)
            .unwrap();
        assert_ne!(want, 0);

        for q in [
            feature[..7].to_string(),
            feature.clone(),
            feature.to_uppercase(),
        ] {
            app.history.selected = 0;
            app.exec(Action::HistorySearch(q.clone()));
            assert_eq!(app.history.selected, want, "searching for {q}");
        }

        app.history.selected = 0;
        app.exec(Action::HistorySearch(format!("  {}  ", &feature[..10])));
        assert_eq!(app.history.selected, want, "surrounding spaces are ignored");
    }

    #[test]
    fn search_by_hash_finds_commits_that_are_not_loaded_yet() {
        let r = TestRepo::with_commits(PAGE * 2 + 50);
        let oldest = hash_of(&r, "HEAD~649");
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::History);
        assert_eq!(
            app.history.commits.len(),
            PAGE,
            "only the first page is loaded"
        );
        assert!(
            !app.history.commits.iter().any(|c| c.hash == oldest),
            "the commit is beyond what is loaded"
        );

        app.exec(Action::HistorySearch(oldest[..8].to_string()));
        let c = selected_commit(&app.history).unwrap();
        assert_eq!(c.hash, oldest);
        assert!(app.history.commits.len() > PAGE * 2);
        assert!(app.history.limit > PAGE * 2);
        assert!(!app.history.searching);
        assert!(
            app.flash.is_none(),
            "no 'no match' message: {:?}",
            app.flash.as_ref().map(|f| &f.text)
        );
    }

    #[test]
    fn search_by_hash_in_the_background_keeps_the_ui_responsive() {
        let r = TestRepo::with_commits(PAGE + 100);
        let oldest = hash_of(&r, "HEAD~399");
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);
        assert_eq!(app.history.commits.len(), PAGE);

        app.exec(Action::HistorySearch(oldest.clone()));
        assert!(app.history.searching, "the lookup runs in the background");
        assert!(app.busy());
        assert_eq!(app.history.selected, 0, "nothing moved yet");
        assert!(render(&mut app, 140, 30).contains("searching…"));

        settle(&mut app);
        assert!(!app.history.searching);
        assert_eq!(selected_commit(&app.history).unwrap().hash, oldest);
        assert!(!render(&mut app, 140, 30).contains("searching…"));
        assert!(app.history.detail.is_some(), "its details load as usual");
    }

    #[test]
    fn search_by_an_unknown_hash_says_so_and_stays_put() {
        let r = TestRepo::with_commits(PAGE + 20);
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::History);
        app.history.selected = 5;

        app.exec(Action::HistorySearch("0000000".into()));
        assert_eq!(app.history.selected, 5);
        assert!(!app.history.searching);
        let f = app.flash.as_ref().expect("a message");
        assert!(f.text.contains("No commit matches '0000000'"), "{}", f.text);
        assert_eq!(app.history.commits.len(), PAGE, "nothing extra was loaded");
    }

    #[test]
    fn short_queries_never_trigger_a_deep_search() {
        let r = TestRepo::with_commits(PAGE + 20);
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);
        app.exec(Action::HistorySearch("zzz".into()));
        assert!(!app.history.searching);
        let oldest = app.history.commits.last().unwrap().hash.clone();
        app.exec(Action::HistorySearch(oldest[..3].to_string()));
        assert!(
            !app.history.searching,
            "three digits are not treated as a hash"
        );
    }

    #[test]
    fn hash_search_only_looks_at_the_scope_shown() {
        let r = TestRepo::with_commits(PAGE + 20);
        r.sh(&["switch", "-q", "-c", "side", "HEAD~310"]);
        r.sh(&["commit", "-q", "--allow-empty", "-m", "side only"]);
        let side = hash_of(&r, "HEAD");
        r.sh(&["switch", "-q", "main"]);

        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::History);
        app.on_key(press('a'));
        assert_eq!(app.history.scope, LogScope::Head);
        app.exec(Action::HistorySearch(side[..8].to_string()));
        let f = app.flash.as_ref().expect("a message");
        assert!(f.text.contains("No commit matches"), "{}", f.text);

        app.on_key(press('a'));
        assert_eq!(app.history.scope, LogScope::All);
        app.exec(Action::HistorySearch(side[..8].to_string()));
        assert_eq!(selected_commit(&app.history).unwrap().hash, side);
    }

    #[test]
    fn a_hash_search_is_dropped_when_the_scope_changes_meanwhile() {
        let r = TestRepo::with_commits(PAGE + 100);
        let oldest = hash_of(&r, "HEAD~399");
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);

        app.exec(Action::HistorySearch(oldest.clone()));
        assert!(app.history.searching);
        app.on_key(press('a'));
        assert!(!app.history.searching, "switching scope cancels the wait");
        settle(&mut app);
        assert_eq!(app.history.selected, 0);
        assert_eq!(
            app.history.commits.len(),
            PAGE,
            "the late answer was ignored"
        );
    }

    #[test]
    fn a_text_search_still_wins_when_it_matches_something_loaded() {
        let (_r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        app.exec(Action::HistorySearch("feature".into()));
        assert!(
            selected_commit(&app.history)
                .unwrap()
                .subject
                .contains("feature")
        );
    }

    // ---- search by several hashes ---------------------------------------------------

    #[test]
    fn several_hashes_are_stepped_through_with_n_and_big_n() {
        let (r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        let feature = hash_of(&r, "main^2");
        let first = hash_of(&r, "main^1^");
        let pos = |app: &App, h: &str| app.history.commits.iter().position(|c| c.hash == h);
        let (a, b) = (pos(&app, &feature).unwrap(), pos(&app, &first).unwrap());
        let (lo, hi) = (a.min(b), a.max(b));

        for sep in [" ", ",", ", "] {
            app.history.selected = 0;
            let q = [&feature[..7], &first[..7]].join(sep);
            app.exec(Action::HistorySearch(q));
            assert_eq!(app.history.selected, lo, "the first match from the top");
            app.on_key(press('n'));
            assert_eq!(app.history.selected, hi);
            app.on_key(press('n'));
            assert_eq!(app.history.selected, lo, "n wraps around");
            app.on_key(press('N'));
            assert_eq!(app.history.selected, hi, "N goes back");
            assert!(app.flash.is_none(), "all of them were found");
        }
    }

    #[test]
    fn several_hashes_beyond_the_first_page_are_all_reachable() {
        let r = TestRepo::with_commits(PAGE * 2 + 50);
        let deep = hash_of(&r, "HEAD~600");
        let deeper = hash_of(&r, "HEAD~649");
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::History);
        assert_eq!(app.history.commits.len(), PAGE);

        app.exec(Action::HistorySearch(format!(
            "{},{}",
            &deeper[..8],
            &deep[..8]
        )));
        assert_eq!(selected_commit(&app.history).unwrap().hash, deep);
        assert!(app.history.commits.len() > 649);
        app.on_key(press('n'));
        assert_eq!(selected_commit(&app.history).unwrap().hash, deeper);
        app.on_key(press('n'));
        assert_eq!(selected_commit(&app.history).unwrap().hash, deep);
        assert!(app.flash.is_none());
    }

    #[test]
    fn several_old_hashes_in_the_background_select_the_newest_one() {
        let r = TestRepo::with_commits(PAGE + 100);
        let (older, newer) = (hash_of(&r, "HEAD~399"), hash_of(&r, "HEAD~350"));
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);

        app.exec(Action::HistorySearch(format!(
            "{} {}",
            &older[..8],
            &newer[..8]
        )));
        assert!(app.history.searching);
        assert_eq!(app.history.selected, 0, "nothing was loaded to jump to yet");
        settle(&mut app);
        assert_eq!(selected_commit(&app.history).unwrap().hash, newer);
        app.on_key(press('n'));
        assert_eq!(selected_commit(&app.history).unwrap().hash, older);
    }

    #[test]
    fn a_loaded_hash_is_selected_at_once_while_an_old_one_is_fetched() {
        let r = TestRepo::with_commits(PAGE + 100);
        let (near, far) = (hash_of(&r, "HEAD~5"), hash_of(&r, "HEAD~399"));
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);

        app.exec(Action::HistorySearch(format!(
            "{} {}",
            &near[..8],
            &far[..8]
        )));
        assert_eq!(
            app.history.selected, 5,
            "no waiting for the one that is loaded"
        );
        assert!(app.history.searching, "the other is still being looked for");
        assert!(render(&mut app, 140, 30).contains("searching…"));

        settle(&mut app);
        assert_eq!(
            app.history.selected, 5,
            "you are not pulled away from the match"
        );
        assert_eq!(app.history.commits.len(), PAGE + 100);
        app.on_key(press('n'));
        assert_eq!(selected_commit(&app.history).unwrap().hash, far);
        app.on_key(press('n'));
        assert_eq!(selected_commit(&app.history).unwrap().hash, near);
    }

    #[test]
    fn hashes_that_are_not_commits_are_named() {
        // everything is loaded
        let (r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        let first = hash_of(&r, "main^1^");
        app.exec(Action::HistorySearch(format!("0000000 {}", &first[..7])));
        assert_eq!(selected_commit(&app.history).unwrap().hash, first);
        let f = app.flash.as_ref().expect("a message");
        assert_eq!(f.text, "Found 1 of 2 hashes (not found: 0000000)");

        // older commits could still be fetched, so the lookup runs and then names the rest
        let r = TestRepo::with_commits(PAGE + 20);
        let near = hash_of(&r, "HEAD~5");
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::History);
        app.exec(Action::HistorySearch(format!("{} 0000000", &near[..7])));
        assert_eq!(app.history.selected, 5);
        let f = app.flash.as_ref().expect("a message");
        assert_eq!(f.text, "Found 1 of 2 hashes (not found: 0000000)");
    }

    #[test]
    fn no_hash_found_means_no_match_and_nothing_moves() {
        let r = TestRepo::with_commits(PAGE + 20);
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::History);
        app.history.selected = 7;
        app.exec(Action::HistorySearch("0000000, 1111111".into()));
        assert_eq!(app.history.selected, 7);
        assert!(!app.history.searching);
        let f = app.flash.as_ref().expect("a message");
        assert_eq!(f.text, "No commit matches '0000000, 1111111'");
        assert_eq!(app.history.commits.len(), PAGE, "nothing extra was loaded");
    }

    #[test]
    fn words_that_look_like_hashes_are_still_searched_as_text() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "first commit");
        r.commit_file("b.txt", "b\n", "dead beef");
        r.commit_file("c.txt", "c\n", "third commit");
        let mut app = App::new(r.git.clone());
        app.set_tab(crate::app::Tab::History);
        app.exec(Action::HistorySearch("dead beef".into()));
        assert_eq!(selected_commit(&app.history).unwrap().subject, "dead beef");
        assert!(
            app.flash.is_none(),
            "{:?}",
            app.flash.as_ref().map(|f| &f.text)
        );
    }

    #[test]
    fn a_newer_search_makes_the_pending_hash_search_stale() {
        let r = TestRepo::with_commits(PAGE + 100);
        let far = hash_of(&r, "HEAD~399");
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);

        app.exec(Action::HistorySearch(far));
        assert!(app.history.searching);
        app.exec(Action::HistorySearch("number 250 with".into()));
        assert!(!app.history.searching);
        let at = app.history.selected;
        assert_eq!(at, 149);
        settle(&mut app);
        assert_eq!(app.history.selected, at, "the late answer did not move you");
        assert_eq!(app.history.commits.len(), PAGE);
    }

    #[test]
    fn the_search_popup_says_hashes_and_the_hint_fits() {
        let (_r, mut app) = repo_with_history();
        app.set_tab(crate::app::Tab::History);
        app.on_key(press('/'));
        let screen = render(&mut app, 120, 30);
        assert!(
            screen.contains("commit hash(es) (n / N to repeat)"),
            "{screen}"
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

    // ---- background loading ---------------------------------------------------------

    use std::time::Duration;

    fn settle(app: &mut App) {
        let start = Instant::now();
        loop {
            app.tick();
            if !app.busy() {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "background work never finished"
            );
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    fn render(app: &mut App, w: u16, h: u16) -> String {
        use ratatui::{Terminal, backend::TestBackend};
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

    fn history_app(commits: usize) -> (TestRepo, App) {
        let r = TestRepo::new();
        for i in 0..commits {
            r.commit_file(
                &format!("f{i}.txt"),
                &format!("{i}\n"),
                &format!("commit {i}"),
            );
        }
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);
        (r, app)
    }

    #[test]
    fn holding_a_key_starts_no_git_work_until_you_pause() {
        let (_r, mut app) = history_app(30);
        assert!(
            app.history.detail.is_some(),
            "the first commit was loaded in the background"
        );
        let cached_before = app.history.details.len();

        for _ in 0..15 {
            app.on_key(press('j'));
        }
        assert_eq!(selected_commit(&app.history).unwrap().subject, "commit 14");
        assert!(
            app.history.inflight.is_empty(),
            "nothing is started while the selection moves"
        );
        assert!(app.history.want.is_some(), "but the final commit is wanted");
        assert!(
            app.history.detail.is_none(),
            "there is no stale detail from another commit"
        );

        std::thread::sleep(DEBOUNCE + Duration::from_millis(30));
        app.tick();
        assert_eq!(
            app.history.inflight.len(),
            2,
            "one job for the details, one for the diff"
        );
        settle(&mut app);
        assert!(app.history.detail.is_some() && !app.history.diff_pending);
        assert_eq!(
            app.history.details.len(),
            cached_before + 1,
            "only the commit you stopped on was loaded, not the 14 you scrolled past"
        );
        assert!(
            app.history
                .diff
                .diff
                .lines
                .iter()
                .any(|l| l.raw.contains("f15.txt") || l.raw.contains("+14")),
            "the diff shown belongs to the selected commit"
        );
    }

    #[test]
    fn what_the_log_already_knows_is_shown_without_waiting() {
        let (_r, mut app) = history_app(10);
        app.on_key(press('j'));
        assert!(app.history.detail.is_none());
        let screen = render(&mut app, 140, 30);
        let c = selected_commit(&app.history).unwrap().clone();
        assert!(screen.contains(&c.hash), "full hash from the log row");
        assert!(screen.contains("Author  Test"), "author from the log row");
        assert!(
            screen.contains("commit 8"),
            "the subject doubles as the message until it loads"
        );
        assert!(screen.contains("loading the file list"), "{screen}");
        assert!(screen.contains("Loading diff"), "{screen}");
        assert!(
            !screen.contains("f9.txt"),
            "nothing from the previous commit is left on screen"
        );

        settle(&mut app);
        let screen = render(&mut app, 140, 30);
        assert!(screen.contains("f8.txt") && !screen.contains("loading the file list"));
    }

    #[test]
    fn commits_you_already_visited_come_back_instantly() {
        let (_r, mut app) = history_app(12);
        for _ in 0..3 {
            app.on_key(press('j'));
            std::thread::sleep(DEBOUNCE + Duration::from_millis(20));
            settle(&mut app);
        }
        app.on_key(press('k')); // back to a commit that was loaded before: no tick, no wait
        assert!(app.history.detail.is_some());
        assert!(!app.history.diff_pending);
        assert!(app.history.want.is_none());
        assert!(!app.history.diff.diff.is_empty());
        assert!(app.history.inflight.is_empty());
    }

    #[test]
    fn a_file_diff_waits_for_the_file_list_then_loads() {
        let r = TestRepo::new();
        r.commit_file("one.txt", "1\n", "first");
        r.write("two.txt", "2\n");
        r.write("three.txt", "3\n");
        r.sh(&["add", "."]);
        r.sh(&["commit", "-q", "-m", "two files"]);
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        app.on_key(press('j'));
        assert_eq!(app.history.file_sel, 1);
        assert!(app.history.diff_pending);
        settle(&mut app);
        let diff: String = app
            .history
            .diff
            .diff
            .lines
            .iter()
            .map(|l| l.raw.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            diff.contains("three.txt") && !diff.contains("two.txt"),
            "{diff}"
        );
    }

    #[test]
    fn results_for_old_display_options_are_dropped() {
        let (_r, mut app) = history_app(5);
        app.on_key(press('j'));
        assert!(app.history.diff_pending);
        let hash = selected_commit(&app.history).unwrap().hash.clone();
        let old_gen = app.diff_gen;
        let mut s = app.settings.clone();
        s.context_lines = 8;
        app.update_settings(s);
        assert_eq!(app.diff_gen, old_gen + 1);

        on_diff(
            &mut app,
            hash.clone(),
            0,
            old_gen,
            Ok("diff --git a/x b/x\n+stale\n".into()),
        );
        assert!(app.history.diff_pending, "the stale diff was not shown");
        assert!(
            !app.history
                .diff
                .diff
                .lines
                .iter()
                .any(|l| l.raw.contains("stale"))
        );
        let key = (hash, 0);
        assert!(
            app.history.diffs.get(&key).is_none(),
            "and not cached either"
        );
    }

    #[test]
    fn more_history_is_paged_in_without_blocking_and_keeps_the_selection() {
        let r = TestRepo::with_commits(350);
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);
        assert_eq!(app.history.commits.len(), 300);
        assert!(!app.history.exhausted);

        app.on_key(press('G')); // jump to the end of what is loaded
        assert!(
            app.history.loading_more,
            "the next page is requested in the background"
        );
        let at_end = selected_commit(&app.history).unwrap().hash.clone();
        assert_eq!(
            app.history.commits.len(),
            300,
            "the screen did not wait for it"
        );
        let screen = render(&mut app, 140, 24);
        assert!(screen.contains("loading…"), "the title says so:\n{screen}");

        settle(&mut app);
        assert!(!app.history.loading_more);
        assert_eq!(app.history.commits.len(), 350);
        assert!(app.history.exhausted);
        assert_eq!(
            selected_commit(&app.history).unwrap().hash,
            at_end,
            "same commit stays selected"
        );

        // dragging the scrollbar to the bottom of a long list also pages in more
        let r2 = TestRepo::with_commits(350);
        let mut app2 = App::new(r2.git.clone());
        app2.jobs.enabled = true;
        app2.set_tab(crate::app::Tab::History);
        settle(&mut app2);
        render(&mut app2, 140, 24);
        app2.scroll_to(crate::hits::Pane::HistoryGraph, 1.0);
        app2.tick();
        assert!(app2.history.loading_more || app2.history.commits.len() > 300);
        settle(&mut app2);
        assert_eq!(app2.history.commits.len(), 350);
    }

    #[test]
    fn switching_scope_cancels_a_pending_page() {
        let r = TestRepo::with_commits(350);
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.set_tab(crate::app::Tab::History);
        settle(&mut app);
        app.on_key(press('G'));
        assert!(app.history.loading_more);
        app.on_key(press('a')); // all branches -> current branch: restarts at one page
        assert!(!app.history.loading_more);
        settle(&mut app);
        assert_eq!(app.history.scope, LogScope::Head);
        assert_eq!(
            app.history.commits.len(),
            300,
            "the superseded page was ignored"
        );
    }
}

#[cfg(test)]
mod perf {
    use super::*;
    use std::time::Instant;

    fn big_repo(commits: usize) -> crate::git::testutil::TestRepo {
        crate::git::testutil::TestRepo::with_commits(commits)
    }

    fn wait_idle(app: &mut App) {
        let start = Instant::now();
        while app.busy() {
            app.tick();
            assert!(start.elapsed() < std::time::Duration::from_secs(30));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        app.tick();
    }

    fn profile(label: &str, background: bool, r: &crate::git::testutil::TestRepo) {
        use ratatui::{Terminal, backend::TestBackend};
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = background;
        app.set_tab(crate::app::Tab::History);
        wait_idle(&mut app);
        let mut term = Terminal::new(TestBackend::new(180, 50)).unwrap();

        let t = Instant::now();
        for _ in 0..20 {
            term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        }
        let draw = t.elapsed() / 20;

        // holding `j`: key event + redraw, with no pause between presses
        let t = Instant::now();
        for _ in 0..60 {
            app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
            app.tick();
            term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        }
        let held = t.elapsed() / 60;

        let t = Instant::now();
        wait_idle(&mut app);
        let settle = t.elapsed();
        println!(
            "{label:<28} draw {draw:>8.2?}/frame | held `j` {held:>8.2?}/step | settle after release {settle:>8.2?} | {} rows",
            app.history.commits.len()
        );
    }

    #[test]
    #[ignore = "profiling: cargo test perf_history -- --ignored --nocapture"]
    fn perf_history() {
        let r = big_repo(3000);
        profile("inline git (old behaviour)", false, &r);
        profile("background + debounce + cache", true, &r);
    }
}
